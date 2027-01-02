//! A session of another machine that goes on here: whether it can, asked while it is still at work
//! there, and then the work that it brings, laid into the folder of the same project.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tonic::Status;

use super::Links;
use super::book::Peer as Machine;
use super::letters::{bad, sessions_of};
use super::parcel::Packed;
use super::placing::{projects_in, root_there, root_to_be};
use crate::model::api::ApiError;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool;
use crate::router::server::Router;
use crate::router::sessions::bundle::{Bundled, FILE, Goes, Lies, lay};
use crate::router::sessions::http::off;
use crate::router::sessions::moving::{Leaving, Move, elsewhere};
use crate::router::sessions::projects::{self, Project};
use crate::router::sessions::{Sessions, shelf};
use crate::session::container::{Room, refusal};
use crate::session::event::Opened;
use crate::session::ids::SessionId;
use crate::session::wired::unpacked;
use crate::wire::made::{NewTeam, Started};

/// In cdeck's folder: what of a session is on its way to another machine, or from one.
const MOVING: &str = "moving";

/// What the machine sends on which the session was.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Arrival {
    pub to: Move,
    pub old: Opened,
    /// Its folder, as it is known there.
    pub project: Project,
    /// The container to work in, `none`, or what the project says.
    pub image: Option<String>,
    /// Nothing while it is only asked.
    pub brings: Option<Brings>,
}

/// What a session brings once it has stopped there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Brings {
    pub leaving: Leaving,
    pub work: Bundled,
    /// The commits that the remote does not have.
    pub file: Option<Packed>,
}

/// An empty folder of cdeck's for what is on its way, gone with this.
pub(super) struct OnTheWay(pub PathBuf);

impl OnTheWay {
    pub fn of(home: &Home, id: &SessionId) -> Result<Self, ApiError> {
        if !id.is_safe() {
            return Err(ApiError::invalid("that is no session"));
        }
        let at = home.root().join(MOVING).join(&id.0);
        std::fs::create_dir_all(&at)?;
        Ok(Self(at))
    }
}

impl Drop for OnTheWay {
    fn drop(&mut self) {
        let at = std::mem::take(&mut self.0);
        pool::beside(move || drop(std::fs::remove_dir_all(at)));
    }
}

/// A machine that a session comes to.
struct Here {
    home: Home,
    env: Env,
    sessions: Arc<Sessions>,
}

impl Here {
    /// The root of the project here, or where it goes.
    fn root(&self, project: &Project) -> Result<PathBuf, ApiError> {
        let here = projects_in(&self.sessions.projects()?);
        let root = root_there(project, &here).unwrap_or_else(|| root_to_be(project));
        let root = projects::whole(&self.env, Path::new(&root));
        root.is_absolute()
            .then_some(root)
            .ok_or_else(|| ApiError::invalid("There is no folder here that it could work in."))
    }

    fn room(&self, cwd: &Path, image: Option<&str>) -> Result<Option<Room>, ApiError> {
        let room = Room::of(&self.home, &self.env, cwd, image).map_err(ApiError::invalid)?;
        let why = room
            .as_ref()
            .and_then(|room| refusal(&self.home, &self.env, room));
        why.map_or(Ok(room), |why| Err(ApiError::invalid(why)))
    }

    /// Whether it can go on here. Its project is fetched meanwhile, where it is not here.
    fn could(&self, arrival: &Arrival) -> Result<(), ApiError> {
        let root = self.root(&arrival.project)?;
        let cwd = root.join(&arrival.project.within);
        let old = Opened {
            cwd: cwd.clone(),
            ..arrival.old.clone()
        };
        self.sessions.could_arrive(&old, &arrival.to)?;
        if let Some(from) = arrival.project.from.as_ref().filter(|_| !root.exists()) {
            let from = from.anywhere();
            projects::clone(&from, &root, &self.env)?;
        }
        self.room(&cwd, arrival.image.as_deref()).map(drop)
    }

    /// Lay out the work that came, `way` being where its file lies.
    fn lays(&self, arrival: &Arrival, brings: &Brings, way: &Path) -> Result<Lies, ApiError> {
        let root = self.root(&arrival.project)?;
        let file = brings.file.as_ref().map(|_| way.join(FILE));
        let goes = Goes {
            work: &brings.work,
            file: file.as_deref(),
            root: &root,
            from: arrival.project.from.as_ref(),
            id: &arrival.to.id,
        };
        let all = shelf::list(&self.home);
        let is_busy = |at: &Path| all.iter().any(|row| works_in(row, at));
        lay(&self.env, &goes, &is_busy, &way.join("index"))
    }
}

/// Whether the session of `row` is at work in `folder`.
fn works_in(row: &serde_json::Value, folder: &Path) -> bool {
    let cwd = row
        .pointer("/opened/cwd")
        .and_then(serde_json::Value::as_str);
    shelf::is_at_work(row) && cwd.is_some_and(|cwd| Path::new(cwd).starts_with(folder))
}

fn no(error: ApiError) -> Status {
    let hint = error
        .hint
        .map_or_else(String::new, |hint| format!(" {hint}"));
    bad(format!("{}{hint}", error.message))
}

impl Links {
    /// `Fleet.Arrive`, on the line of `machine`.
    pub(super) async fn takes_in(
        &self,
        router: &Arc<Router>,
        machine: &Machine,
        new: NewTeam,
    ) -> Result<Started, Status> {
        let arrival: Arrival = unpacked(&new.brief).map_err(bad)?;
        let sessions = sessions_of(router).map_err(no)?;
        let here = Here {
            home: self.home.clone(),
            env: self.env.clone(),
            sessions: Arc::clone(sessions),
        };
        let id = arrival.to.id.0.clone();
        match arrival.brings.clone() {
            None => off(move || here.could(&arrival)).await,
            Some(brings) => self.settles_in(machine, here, arrival, brings).await,
        }
        .map_err(no)?;
        Ok(Started {
            id: id.clone(),
            session: id,
            ..Started::default()
        })
    }

    async fn settles_in(
        &self,
        machine: &Machine,
        here: Here,
        arrival: Arrival,
        brings: Brings,
    ) -> Result<(), ApiError> {
        // Two that come to one folder at the same moment do not both get it.
        let _one = self.starting.lock().await;
        let (home, id) = (self.home.clone(), arrival.to.id.clone());
        let way = off(move || OnTheWay::of(&home, &id)).await?;
        self.lays(&machine.machine, brings.file.as_slice(), &way.0)
            .await
            .map_err(ApiError::conflict)?;
        let sessions = Arc::clone(&here.sessions);
        let (lies, leaving, to, room) = off(move || {
            let lies = here.lays(&arrival, &brings, &way.0)?;
            let cwd = lies.at.join(&arrival.project.within);
            let room = here.room(&cwd, arrival.image.as_deref());
            let mut leaving = brings.leaving;
            leaving.old = elsewhere(
                leaving.old,
                cwd,
                room.as_ref().ok().and_then(Option::as_ref),
            );
            Ok((lies, leaving, arrival.to, room))
        })
        .await?;
        let arrived = match room {
            Ok(room) => sessions.arrives(leaving, to, room).await.map(drop),
            Err(why) => Err(why),
        };
        if arrived.is_err() && lies.is_new {
            pool::beside(move || drop(std::fs::remove_dir_all(lies.at)));
        }
        arrived
    }
}
