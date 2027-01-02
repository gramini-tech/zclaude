//! A new main agent here, for one that works on this machine or another.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tonic::Status;

use super::book::Peer as Machine;
use super::fit::lacks;
use super::letters::{bad, peer_of, sessions_of};
use super::own::facts_of;
use super::parcel::Packed;
use super::{Links, roster};
use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::pool;
use crate::model::spelling::slug;
use crate::router::server::Router;
use crate::router::sessions::http::off;
use crate::router::sessions::projects::{Origin, whole};
use crate::router::sessions::{Open, Sessions, shelf};
use crate::session::block::Block;
use crate::session::fleet::{Begun, Needs, Why};
use crate::session::ids::{OrderId, SessionId};
use crate::session::order::What;
use crate::session::wired::{asked, packed, unpacked};
use crate::wire::made::{Author as Sender, NewTeam, Order, Started};

/// Where one works that belongs to no project.
const OWN: &str = "~/cdeck";

/// What goes to the machine that is to do it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Team {
    pub harness: String,
    pub tier: Option<String>,
    pub set: BTreeMap<String, Value>,
    pub title: String,
    /// The folder there; `None`: an empty one of its own.
    pub cwd: Option<PathBuf>,
    pub from: Option<Origin>,
    pub needs: Needs,
    pub work: String,
    /// What goes along into the empty folder.
    #[serde(default)]
    pub files: Vec<Packed>,
}

/// The words with which it begins, as if they had come in a letter.
fn first_words(id: &SessionId, by: &SessionId, work: &str) -> Order {
    let what = What::Say {
        content: vec![Block::text(work)],
    };
    Order {
        by: Some(Sender {
            session: by.0.clone(),
            said: packed(&Why::Work),
            ..Sender::default()
        }),
        ..asked(id, &OrderId(format!("{id}-work")), &what)
    }
}

/// An empty folder for the session `id`.
fn own_folder(env: &Env, title: &str, id: &SessionId) -> Result<PathBuf, ApiError> {
    let short: String = id.as_str().chars().take(8).collect();
    let own = PathBuf::from(format!("{OWN}/{}-{short}", slug(title)));
    let own = whole(env, &own);
    std::fs::create_dir_all(&own)
        .map_err(|error| ApiError::invalid(format!("{}: {error}", own.display())))?;
    Ok(own)
}

/// Its own id, who starts it, and what it is to do.
fn read(new: &NewTeam) -> Result<(SessionId, SessionId, Team), Status> {
    let team: Team = unpacked(&new.brief).map_err(bad)?;
    let by = new.by.as_ref().map(|by| by.session.as_str());
    let ids = [new.id.as_str(), by.unwrap_or_default()].map(SessionId::from);
    let [id, by] = Some(ids)
        .filter(|ids| ids.iter().all(SessionId::is_safe))
        .ok_or_else(|| bad("that is no session"))?;
    Ok((id, by, team))
}

impl Links {
    /// `Fleet.Start`, on the line of `machine`: a new main agent here. This machine looks once more
    /// whether it has what is needed: two that start at the same moment do not get the same room.
    pub(super) async fn takes_team(
        &self,
        router: &Arc<Router>,
        machine: &Machine,
        new: NewTeam,
    ) -> Result<Started, Status> {
        let (id, by, mut team) = read(&new)?;
        if team.files.is_empty() {
            return self.begins(router, machine, (id, by), team).await;
        }
        // Not brought for nothing.
        self.has_now(router, &team.needs).await?;
        let folder = self.unpacks(machine, &id, &team).await.map_err(bad)?;
        team.cwd = Some(folder.clone());
        let begun = self.begins(router, machine, (id, by), team).await;
        if begun.is_err() {
            pool::beside(move || drop(std::fs::remove_dir_all(folder)));
        }
        begun
    }

    /// An empty folder with the files that came along.
    async fn unpacks(
        &self,
        machine: &Machine,
        id: &SessionId,
        team: &Team,
    ) -> Result<PathBuf, String> {
        let (env, title, of) = (self.env.clone(), team.title.clone(), id.clone());
        let folder = off(move || own_folder(&env, &title, &of)).await;
        let folder = folder.map_err(|error| error.message)?;
        self.lays(&machine.machine, &team.files, &folder).await?;
        Ok(folder)
    }

    async fn begins(
        &self,
        router: &Arc<Router>,
        machine: &Machine,
        (id, by): (SessionId, SessionId),
        team: Team,
    ) -> Result<Started, Status> {
        let _one = self.starting.lock().await;
        self.has_now(router, &team.needs).await?;
        let sessions = sessions_of(router).map_err(|error| Status::not_found(error.message))?;
        let work = first_words(&id, &by, &team.work);
        let begun = Begun {
            by: peer_of(machine, &by, &Why::Work),
            needs: team.needs.clone(),
        };
        let cwd = self.open_for(sessions, &id, begun, team).await;
        let cwd = cwd.map_err(|error| bad(error.message))?;
        // It waits where there is no place yet, and is said as soon as there is one.
        self.hear(sessions, machine, &work).await?;
        Ok(Started {
            id: id.0.clone(),
            session: id.0,
            said: cwd.into(),
            refused: None,
        })
    }

    /// Refuse what this machine has no room for at this moment.
    async fn has_now(&self, router: &Arc<Router>, needs: &Needs) -> Result<(), Status> {
        let (home, of, needs) = (self.home.clone(), Arc::clone(router), needs.clone());
        let lacks = pool::blocking(move || {
            let mut is = facts_of(&home, &of, &[]);
            if let Some(is) = is.as_object_mut() {
                is.insert("teams".to_owned(), shelf::list(&home).into());
            }
            let label = crate::model::router_state::hostname();
            let row = json!({ "id": "", "label": label, "me": true, "up": true, "is": is });
            let all = roster::of(&json!({ "machines": [row] }));
            all.first().and_then(|machine| lacks(machine, &needs))
        })
        .await;
        lacks.map_or(Ok(()), |why| Err(Status::resource_exhausted(why)))
    }

    async fn open_for(
        &self,
        sessions: &Arc<Sessions>,
        id: &SessionId,
        begun: Begun,
        team: Team,
    ) -> Result<String, ApiError> {
        let (env, sessions, id) = (self.env.clone(), Arc::clone(sessions), id.clone());
        off(move || {
            let cwd = match team.cwd {
                Some(cwd) => cwd,
                None => own_folder(&env, &team.title, &id)?,
            };
            let shown = sessions.open(Open {
                id,
                cwd,
                from: team.from,
                harness: Some(team.harness),
                profile: None,
                tier: team.tier,
                image: None,
                path: None,
                room: None,
                set: team.set,
                born: None,
                begun: Some(begun),
                title: Some(team.title),
            })?;
            let cwd = shown.pointer("/opened/cwd").and_then(Value::as_str);
            Ok(cwd.unwrap_or_default().to_owned())
        })
        .await
    }
}
