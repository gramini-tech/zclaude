//! A main agent starts another one, on the machine that has what the work needs. The new one is no
//! child: it lives on by itself, and its last words come back to who started it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use tonic::{Code, Status};

use super::fit::choose;
use super::letters::sessions_of;
use super::newcomer::Team;
use super::parcel::Packed;
use super::placing::{Placed, comes_from};
use super::roster::Machine;
use super::start::Target;
use super::{Links, roster, who};
use crate::model::api::ApiError;
use crate::model::disk::GIGABYTE;
use crate::native::fetched::is_address;
use crate::router::server::Router;
use crate::session::block::size;
use crate::session::event::Opened;
use crate::session::fleet::{Needs, name_of};
use crate::session::ground::Ground;
use crate::session::ids::SessionId;
use crate::session::options::{Chosen, EFFORT, MODE};
use crate::session::reading::OUTCOME;
use crate::session::wired::packed;
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::made::{Author as Sender, NewTeam};

/// Said where a project is not there and nothing says where it comes from.
const BRING: &str = "The project has no remote to be cloned from: leave out `project` and name in `files` what is to go along.";

/// What a main agent asks for.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wanted {
    outcome: String,
    evidence: String,
    #[serde(default)]
    brief: String,
    #[serde(default)]
    needs: Needs,
    /// A folder of the project that it is to work in, as it is called here.
    /// Or the address of a repository.
    project: Option<String>,
    /// A folder on the machine that it goes to, made there where it is not.
    folder: Option<PathBuf>,
    /// Files and folders of its starter's that go along.
    #[serde(default)]
    files: Vec<String>,
}

/// Why a machine that was chosen does not do it.
enum No {
    /// It has something else to do by now: another one may.
    Full(String),
    Failed(ApiError),
}

impl From<ApiError> for No {
    fn from(error: ApiError) -> Self {
        Self::Failed(error)
    }
}

impl Wanted {
    fn work(&self) -> String {
        let brief = self.brief.trim();
        let work = format!(
            "{OUTCOME}{}\nEvidence: {}",
            self.outcome.trim(),
            self.evidence.trim()
        );
        if brief.is_empty() {
            work
        } else {
            format!("{work}\n\n{brief}")
        }
    }

    fn check(&self) -> Result<(), ApiError> {
        for (name, given) in [("outcome", &self.outcome), ("evidence", &self.evidence)] {
            if given.trim().is_empty() {
                return Err(ApiError::invalid(format!("`{name}` is empty.")));
            }
        }
        let is_placed = self.project.is_some() || self.folder.is_some();
        if is_placed && !self.files.is_empty() {
            return Err(ApiError::invalid(
                "`files` go into an empty folder: leave out `project` and `folder`, or bring them there by a commit.",
            ));
        }
        if self.project.is_some() && self.folder.is_some() {
            return Err(ApiError::invalid("Name `project` or `folder`."));
        }
        Ok(())
    }
}

fn size_of(files: &[Packed]) -> u64 {
    files.iter().map(|file| file.len).sum()
}

/// `needs` with room for what goes along.
fn with_room(mut needs: Needs, files: &[Packed]) -> Needs {
    let more = size_of(files).div_ceil(GIGABYTE);
    let all = needs.disk_gb.unwrap_or(0) + more;
    needs.disk_gb = (all > 0).then_some(all);
    needs
}

/// What went along, for the one that sent it.
fn went_along(files: &[Packed]) -> String {
    let size = size(size_of(files));
    match files.len() {
        0 => String::new(),
        1 => format!(" Your file went along ({size})."),
        many => format!(" {many} files of yours went along ({size})."),
    }
}

fn set_as(chosen: &Chosen) -> BTreeMap<String, Value> {
    let all = [(MODE, &chosen.mode), (EFFORT, &chosen.effort)];
    let set = all
        .into_iter()
        .filter_map(|(key, word)| Some((key.to_owned(), json!(word.as_ref()?))));
    set.collect()
}

/// Who starts it, and what that one is set to.
struct Starter {
    opened: Opened,
    chosen: Chosen,
    files: Vec<Packed>,
}

impl Starter {
    /// What goes to the machine that is to do it: it works as its starter does.
    fn team(&self, wanted: &Wanted, placed: &Placed) -> Team {
        Team {
            harness: self.opened.harness.clone(),
            tier: self.chosen.tier.clone(),
            set: set_as(&self.chosen),
            title: wanted.outcome.clone(),
            ground: placed.ground.clone(),
            needs: wanted.needs.clone(),
            work: wanted.work(),
            files: self.files.clone(),
        }
    }
}

/// Why nothing was begun over a line.
fn no(why: &Status) -> No {
    match why.code() {
        Code::ResourceExhausted => No::Full(why.message().to_owned()),
        Code::Unimplemented => No::Full("it needs an update of cdeck".to_owned()),
        Code::Unavailable | Code::Unknown | Code::Cancelled => {
            No::Failed(ApiError::conflict(format!(
                "The line broke ({}), and whether it began there is not known: `who` shows it if it did.",
                why.message()
            )))
        }
        _ => No::Failed(ApiError::conflict(why.message())),
    }
}

impl Links {
    /// Start what `wanted` asks for, on the best machine that takes it.
    pub(super) async fn starts(
        self: &Arc<Self>,
        router: &Arc<Router>,
        own: &SessionId,
        mut wanted: Wanted,
    ) -> Result<String, ApiError> {
        wanted.check()?;
        let (opened, chosen) = sessions_of(router)?.main_agent(own).await?;
        let id = SessionId::fresh();
        let parcel = self.makes_ready(&id, &opened.cwd, &wanted.files).await;
        let parcel = parcel.map_err(ApiError::invalid)?;
        wanted.needs = with_room(wanted.needs, &parcel.files);
        let files = parcel.files.clone();
        let starter = Starter {
            opened,
            chosen,
            files,
        };
        let all = roster::of(&self.machines());
        let fits = choose(&all, &wanted.needs).map_err(ApiError::conflict)?;
        self.start_on(router, fits, &id, (&starter, &wanted)).await
    }

    /// Begin it on the first of `fits` that still has room.
    async fn start_on(
        self: &Arc<Self>,
        router: &Arc<Router>,
        fits: Vec<&Machine>,
        id: &SessionId,
        work: (&Starter, &Wanted),
    ) -> Result<String, ApiError> {
        let mut full = Vec::new();
        for machine in fits {
            match self.start_at(router, machine, id, work).await {
                Ok(told) => return Ok(told),
                Err(No::Full(why)) => full.push(format!("{}: {why}", machine.label)),
                Err(No::Failed(error)) => return Err(error),
            }
        }
        Err(ApiError::conflict(format!(
            "No machine takes it any more. {}.",
            full.join("; ")
        )))
    }

    async fn start_at(
        self: &Arc<Self>,
        router: &Arc<Router>,
        machine: &Machine,
        id: &SessionId,
        (starter, wanted): (&Starter, &Wanted),
    ) -> Result<String, No> {
        let target = self.target_of(&machine.id)?;
        let placed = self.place_for(router, &target, (starter, wanted)).await?;
        let new = NewTeam {
            id: id.0.clone(),
            by: Some(Sender {
                session: starter.opened.id.0.clone(),
                ..Sender::default()
            }),
            brief: packed(&starter.team(wanted, &placed)),
        };
        let cwd = match self.begin_at(router, &target, new).await {
            Err(No::Failed(error)) if placed.is_only_there() => {
                return Err(No::Failed(error.with_hint(BRING)));
            }
            begun => begun?,
        };
        Ok(format!(
            "{} has the work, in {cwd} on {} ({}). It goes on by itself, and its last words come to you when it is done, also after your turn has ended: do not wait for it.{}{}",
            name_of(&machine.label, id.as_str()),
            machine.label,
            who::has(machine),
            went_along(&starter.files),
            placed
                .note
                .map_or_else(String::new, |note| format!("\n{note}"))
        ))
    }

    /// Where it works at `target`.
    async fn place_for(
        &self,
        router: &Arc<Router>,
        target: &Target,
        (starter, wanted): (&Starter, &Wanted),
    ) -> Result<Placed, ApiError> {
        match (&wanted.project, &wanted.folder) {
            (Some(address), _) if is_address(address) => {
                comes_from(router, target, address.clone()).await
            }
            (Some(project), _) => {
                let folder = starter.opened.cwd.join(project);
                self.placed(router, target, &folder.to_string_lossy()).await
            }
            // A repository on GitHub is for the person to ask for.
            (None, Some(folder)) => Ok(Placed::on(Ground::Folder {
                folder: folder.clone(),
                fresh: false,
                repository: None,
            })),
            (None, None) => Ok(Placed::on(Ground::None {
                called: Some(wanted.outcome.clone()),
            })),
        }
    }

    /// Have it begun at `target`; the folder that it works in there.
    async fn begin_at(
        self: &Arc<Self>,
        router: &Arc<Router>,
        target: &Target,
        new: NewTeam,
    ) -> Result<String, No> {
        let started = match &target.line {
            None => {
                let me = self.kept().map(|kept| kept.book.me.clone());
                let me = me.ok_or_else(|| ApiError::conflict("This machine has no fleet yet."))?;
                self.takes_team(router, &me, new).await
            }
            Some(line) => {
                let over = line.over();
                let over = over.ok_or_else(|| No::Full("its line broke".to_owned()))?;
                let started = FleetClient::new(over).start(new).await;
                started.map(tonic::Response::into_inner)
            }
        };
        let started = started.map_err(|why| no(&why))?;
        Ok(String::from_utf8_lossy(&started.said).into_owned())
    }
}
