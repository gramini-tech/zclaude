//! A session here that goes on on another machine: asked there first, stopped here, and then brought
//! with what its folder has that nobody else does. Where that fails it goes on here.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http::{Request, Response};
use hyper::body::Incoming;
use serde_json::{Value, json};
use tonic::{Code, Status};

use super::Links;
use super::arrivals::{Arrival, Brings, OnTheWay};
use super::letters::sessions_of;
use super::line::Line;
use super::parcel::{Packed, packed};
use super::start::Target;
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::model::env::Env;
use crate::router::server::{Body, Router, json_body, said};
use crate::router::sessions::Sessions;
use crate::router::sessions::bundle::{Packed as Made, may_go, pack};
use crate::router::sessions::http::off;
use crate::router::sessions::moving::{Leaving, Move};
use crate::router::sessions::projects::{self, Project};
use crate::session::ids::SessionId;
use crate::session::wired;
use crate::wire::made::NewTeam;
use crate::wire::made::fleet_client::FleetClient;

/// How often, and how long apart, the other machine is asked whether it has the session, when the line
/// broke while it was taking it in.
const LOOKS: usize = 10;
const APART: Duration = Duration::from_secs(1);

/// The machine that it goes to, with a line.
struct There {
    id: String,
    label: String,
    line: Arc<Line>,
}

/// Why it is not there.
enum No {
    /// It goes on here.
    Refused(ApiError),
    /// Nobody can say: two at work on the same thing would be worse than none.
    Unknown(ApiError),
}

impl From<ApiError> for No {
    fn from(error: ApiError) -> Self {
        Self::Refused(error)
    }
}

impl There {
    /// The session, once it is there.
    async fn shows(&self, id: &SessionId) -> Reply {
        let mut shown = self
            .line
            .call("GET", &format!("sessions/{id}"), &Value::Null)
            .await?;
        if let Some(shown) = shown.as_object_mut() {
            let at = json!({ "id": self.id, "label": self.label });
            shown.insert("at".to_owned(), at);
        }
        Ok(shown)
    }

    async fn asks(&self, arrival: &Arrival) -> Result<(), Status> {
        let over = self.line.over();
        let over = over.ok_or_else(|| Status::unavailable("its line broke"))?;
        let new = NewTeam {
            id: arrival.to.id.0.clone(),
            brief: wired::packed(arrival),
            by: None,
        };
        FleetClient::new(over).arrive(new).await.map(drop)
    }

    /// What its refusal says to the person.
    fn refused(&self, why: &Status) -> ApiError {
        let label = &self.label;
        match why.code() {
            Code::Unimplemented => ApiError::conflict(format!("{label} has an older cdeck."))
                .with_hint("`cdeck self update` there, then move it again."),
            _ => ApiError::conflict(format!("{label}: {}", why.message())),
        }
    }

    /// Bring it, and find out whether it is there when the line breaks meanwhile.
    async fn takes(&self, arrival: &Arrival) -> Result<Value, No> {
        let id = &arrival.to.id;
        match self.asks(arrival).await {
            Ok(()) => Ok(self.shows(id).await.unwrap_or_else(|_| json!({}))),
            Err(why)
                if matches!(
                    why.code(),
                    Code::Unavailable | Code::Unknown | Code::Cancelled
                ) =>
            {
                self.looks_for(id).await
            }
            Err(why) => Err(self.refused(&why).into()),
        }
    }

    async fn looks_for(&self, id: &SessionId) -> Result<Value, No> {
        for _ in 0..LOOKS {
            tokio::time::sleep(APART).await;
            match self.shows(id).await {
                Ok(shown) => return Ok(shown),
                Err(why) if why.kind == ErrorKind::NotFound => return Err(No::Refused(why)),
                Err(_) => {}
            }
        }
        let label = &self.label;
        let why =
            format!("The line to {label} broke, and whether the session is there is not known.");
        Err(No::Unknown(ApiError::conflict(why).with_hint(
            "It stands still here. Write to it to go on here, once you have seen that it is not there.",
        )))
    }
}

/// The work of a folder, packed.
struct Leaves {
    made: Made,
    /// What goes over the line of it, which lies in `way`.
    files: Vec<(Packed, PathBuf)>,
    way: OnTheWay,
}

impl Leaves {
    fn from(env: &Env, folder: &Path, way: OnTheWay) -> Result<Self, ApiError> {
        let made = pack(env, folder, &way.0)?;
        let file = made.file.iter();
        let files = file.map(|file| Ok((packed(&way.0, file)?, file.clone())));
        let files = files.collect::<std::io::Result<_>>()?;
        Ok(Self { made, files, way })
    }
}

/// What the person is told of what did not go along.
fn note(stays: Option<String>, label: &str) -> Option<(String, Value)> {
    let stays = stays?;
    let text = format!("git ignores these, so they are not on {label}: {stays}.");
    Some(("note".to_owned(), text.into()))
}

impl Links {
    /// `POST sessions/{id}/move`.
    pub async fn moves(
        self: &Arc<Self>,
        router: &Arc<Router>,
        id: &SessionId,
        request: Request<Incoming>,
    ) -> Response<Body> {
        match json_body(request).await {
            Ok(body) => said(self.moved_as(router, id, body).await),
            Err(refused) => refused,
        }
    }

    async fn moved_as(&self, router: &Arc<Router>, id: &SessionId, body: Value) -> Reply {
        let to: Move =
            serde_json::from_value(body).map_err(|error| ApiError::invalid(error.to_string()))?;
        let sessions = sessions_of(router)?;
        let Target {
            id: at,
            label,
            line,
        } = self.target(to.to.as_deref().unwrap_or_default(), |_| true)?;
        let to = Move { to: None, ..to };
        let Some(line) = line else {
            return sessions.go_elsewhere(id, to).await;
        };
        let there = There {
            id: at,
            label,
            line,
        };
        // Sent again, it is there by now.
        match there.shows(&to.id).await {
            Err(why) if why.kind == ErrorKind::NotFound => {}
            other => return other,
        }
        self.moves_to(sessions, id, (to, there)).await
    }

    async fn moves_to(
        &self,
        sessions: &Arc<Sessions>,
        id: &SessionId,
        (to, there): (Move, There),
    ) -> Reply {
        let (old, going, image) = sessions.goes_away(id, &to).await?;
        let arrival = Arrival {
            project: self.may_leave(&old.cwd).await?,
            to,
            old,
            image,
            brings: None,
        };
        let asked = there.asks(&arrival).await;
        asked.map_err(|why| there.refused(&why))?;
        let leaving = sessions.left(id, going, &arrival.to.at).await?;
        match self.hands_over(&there, arrival, leaving.clone()).await {
            Ok(shown) => Ok(shown),
            Err(No::Refused(why)) => {
                sessions.stays(&leaving, &why.message).await;
                Err(why)
            }
            Err(No::Unknown(why)) => Err(why),
        }
    }

    /// The project in `folder`, whose work can go along.
    async fn may_leave(&self, folder: &Path) -> Result<Project, ApiError> {
        let (env, folder) = (self.env.clone(), folder.to_owned());
        off(move || {
            may_go(&env, &folder)?;
            projects::of(&folder, &env)
                .ok_or_else(|| ApiError::not_found(format!("{} is not there.", folder.display())))
        })
        .await
    }

    /// Pack what is only here, and have it taken in there.
    async fn hands_over(
        &self,
        there: &There,
        mut arrival: Arrival,
        leaving: Leaving,
    ) -> Result<Value, No> {
        let id = arrival.to.id.clone();
        let (home, env, of) = (self.home.clone(), self.env.clone(), id.clone());
        let folder = arrival.old.cwd.clone();
        let leaves = off(move || Leaves::from(&env, &folder, OnTheWay::of(&home, &of)?)).await?;
        let (way, made) = (leaves.way, leaves.made);
        let parcel = self.offers(&id, leaves.files);
        arrival.brings = Some(Brings {
            leaving,
            work: made.work,
            file: parcel.files.first().cloned(),
        });
        let mut shown = there.takes(&arrival).await?;
        drop((parcel, way));
        if let Some(shown) = shown.as_object_mut() {
            shown.extend(note(made.stays, &there.label));
        }
        Ok(shown)
    }
}
