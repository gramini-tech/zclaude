//! A new team, wherever it is to work. The daemon that a person is at chooses the machine, finds
//! the project there or says where to clone it from, and opens the session; every surface sends the
//! same one call.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use http::Request;
use http_body_util::{BodyExt as _, Full};
use serde_json::{Map, Value, json};

use super::line::Line;
use super::{API, Links};
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::router::server::Router;
use crate::router::sessions::http::off;
use crate::router::sessions::projects::{self, Origin, Project};

/// In place of a machine's name: the one with the most room.
pub const ANY: &str = "any";

/// Where a team is to work.
struct Target {
    id: String,
    label: String,
    /// `None`: this machine.
    line: Option<Arc<Line>>,
}

/// The machine of the list with the most room, this one before others that have as much. One that
/// cannot tell comes last.
pub(super) fn with_most_room(all: &[Value]) -> Option<&Value> {
    let takes = |row: &&Value| {
        let api = row.pointer("/is/api").and_then(Value::as_u64);
        row.get("up") == Some(&Value::Bool(true)) && api.is_some_and(|api| api >= u64::from(API))
    };
    let room = |row: &Value| row.pointer("/is/room").and_then(Value::as_u64);
    let mut best: Option<&Value> = None;
    for row in all.iter().filter(takes) {
        if best.is_none_or(|best| room(row) > room(best)) {
            best = Some(row);
        }
    }
    best
}

impl Line {
    /// One call to the machine, with its answer whole.
    async fn call(&self, method: &str, path: &str, body: &Value) -> Reply {
        let label = self.peer().label;
        let lost = |why: String| {
            ApiError::new(
                ErrorKind::Upstream,
                format!("{label} does not answer: {why}."),
            )
            .with_hint("`cdeck machines` shows when it was last seen.")
        };
        let bytes = if body.is_null() {
            Bytes::new()
        } else {
            body.to_string().into()
        };
        let request = Request::builder()
            .method(method)
            .uri(format!("http://cdeck/__cdeck/api/{path}"))
            .header("content-type", "application/json")
            .body(
                Full::new(bytes)
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            )
            .map_err(|error| ApiError::invalid(error.to_string()))?;
        let answer = self.ask(request).await.map_err(lost)?;
        let status = answer.status();
        let body = answer.into_body().collect().await;
        let body = body.map_err(|error| lost(error.to_string()))?.to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        if status.is_success() {
            return Ok(body);
        }
        let says = |name: &str| body.get(name).and_then(Value::as_str);
        let why = says("error").unwrap_or("it refused").to_owned();
        let error = ApiError::new(
            ErrorKind::from_status(status.as_u16()),
            format!("{label}: {why}"),
        );
        Err(match says("hint") {
            Some(hint) => error.with_hint(hint),
            None => error,
        })
    }
}

/// The projects a machine named.
fn projects_in(said: &Value) -> Vec<Project> {
    let all = said.get("projects").cloned().unwrap_or_default();
    serde_json::from_value(all).unwrap_or_default()
}

fn is_at(project: &Project, folder: &str) -> bool {
    project.path == Path::new(folder) || project.home.as_deref() == Some(folder)
}

/// Where `project` is, or goes, on a machine that has the projects `theirs`.
fn place_of(project: &Project, theirs: &[Project]) -> (String, Option<Origin>) {
    let join = |root: String| match project.within.as_str() {
        "" => root,
        within => format!("{root}/{within}"),
    };
    let Some(from) = &project.from else {
        let there = project.home.clone();
        let whole = || project.path.to_string_lossy().into_owned();
        return (there.unwrap_or_else(whole), None);
    };
    let same = theirs
        .iter()
        .find(|one| one.from.as_ref().is_some_and(|f| f.key() == from.key()));
    match same {
        Some(one) => (join(one.root()), None),
        None => (join(project.root()), Some(from.clone())),
    }
}

impl Links {
    /// `POST start`: what `POST sessions` takes, and `at`, a machine's name or [`ANY`]. The answer
    /// is the session's, with `at` where it works on another machine, and `note` for what is not
    /// there.
    pub async fn start(&self, router: &Arc<Router>, open: Value) -> Reply {
        let Value::Object(mut open) = open else {
            return Err(ApiError::invalid("say what to open"));
        };
        let at = open.remove("at");
        let at = at.as_ref().and_then(Value::as_str).unwrap_or_default();
        let folder = open.get("cwd").and_then(Value::as_str);
        let folder = folder.unwrap_or_default().trim().to_owned();
        if folder.is_empty() {
            return Err(ApiError::invalid("Name the folder to work in."));
        }
        let here = {
            let (env, folder) = (self.env.clone(), PathBuf::from(&folder));
            off(move || Ok(projects::of(&projects::whole(&env, &folder), &env))).await?
        };
        let target = self.target(router, at, here.as_ref()).await?;
        let mut note = None;
        match (&here, &target.line) {
            (Some(_), None) => {}
            (Some(project), Some(line)) => {
                let theirs = projects_in(&line.call("GET", "projects", &Value::Null).await?);
                let path = project.path.clone();
                let only = off(move || Ok(projects::only_here(&path))).await?;
                note = only.map(|what| {
                    format!("{} works without what is only here: {what}.", target.label)
                });
                goes_to(&mut open, place_of(project, &theirs));
            }
            (None, line) => {
                let theirs = match line {
                    Some(line) => projects_in(&line.call("GET", "projects", &Value::Null).await?),
                    None => self.projects_here(router).await?,
                };
                // Unknown there too: a machine that knows it says where it comes from.
                if !theirs.iter().any(|one| is_at(one, &folder))
                    && let Some(project) = self.known_elsewhere(&target, &folder).await
                {
                    goes_to(&mut open, place_of(&project, &theirs));
                }
            }
        }
        let open = Value::Object(open);
        let opened = match &target.line {
            Some(line) => line.call("POST", "sessions", &open).await,
            None => self.open_here(router, open).await,
        };
        let mut opened = opened.map_err(|error| {
            let has_none = here.as_ref().is_some_and(|project| project.from.is_none());
            if target.line.is_some() && has_none && error.kind == ErrorKind::Invalid {
                error.with_hint("The project has no remote here that it could be cloned from.")
            } else {
                error
            }
        })?;
        if let Some(opened) = opened.as_object_mut() {
            if target.line.is_some() {
                let at = json!({ "id": target.id, "label": target.label });
                opened.insert("at".to_owned(), at);
            }
            opened.extend(note.map(|note| ("note".to_owned(), json!(note))));
        }
        Ok(opened)
    }

    async fn target(
        &self,
        router: &Arc<Router>,
        at: &str,
        here: Option<&Project>,
    ) -> Result<Target, ApiError> {
        let this = Target {
            id: String::new(),
            label: String::new(),
            line: None,
        };
        // Nothing to clone from: it can only work where it is.
        let is_bound = here.is_some_and(|project| project.from.is_none());
        let name = match at {
            "" => return Ok(this),
            ANY => match elsewhere(&self.machines(router).await, is_bound) {
                Some(id) => id,
                None => return Ok(this),
            },
            name => name.to_owned(),
        };
        let (peer, line) = self.find(&name).ok_or_else(|| {
            ApiError::not_found(format!("There is no machine {name:?} here."))
                .with_hint("`cdeck machines` lists them.")
        })?;
        Ok(Target {
            id: peer.machine,
            label: peer.label,
            line,
        })
    }

    async fn projects_here(&self, router: &Arc<Router>) -> Result<Vec<Project>, ApiError> {
        let Some(sessions) = router.sessions.clone() else {
            return Ok(Vec::new());
        };
        Ok(projects_in(&off(move || sessions.projects()).await?))
    }

    /// The project that another machine than `target` has in `folder`.
    async fn known_elsewhere(&self, target: &Target, folder: &str) -> Option<Project> {
        let lines: Vec<Arc<Line>> = {
            let state = self.state();
            let others = state.lines.iter().filter(|(id, _)| **id != target.id);
            others.map(|(_, line)| Arc::clone(line)).collect()
        };
        for line in lines.iter().filter(|line| line.is_up()) {
            let said = line.call("GET", "projects", &Value::Null).await;
            let theirs = projects_in(&said.unwrap_or_default());
            if let Some(found) = theirs.into_iter().find(|one| is_at(one, folder)) {
                return Some(found);
            }
        }
        None
    }

    async fn open_here(&self, router: &Arc<Router>, open: Value) -> Reply {
        let Some(sessions) = router.sessions.clone() else {
            return Err(ApiError::internal("this daemon keeps no sessions"));
        };
        let open = serde_json::from_value(open);
        let open = open.map_err(|error: serde_json::Error| ApiError::invalid(error.to_string()))?;
        off(move || sessions.open(open)).await
    }
}

/// The machine that `any` means, when that is another one than this. What is bound to its place
/// stays there.
fn elsewhere(all: &Value, is_bound: bool) -> Option<String> {
    let most = all.get("most_room").filter(|_| !is_bound)?;
    let is_here = Some(most) == all.pointer("/machines/0/id");
    most.as_str().filter(|_| !is_here).map(ToOwned::to_owned)
}

fn goes_to(open: &mut Map<String, Value>, (path, from): (String, Option<Origin>)) {
    open.insert("cwd".to_owned(), json!(path));
    open.extend(from.map(|from| ("from".to_owned(), json!(from))));
}

#[cfg(test)]
#[path = "start_tests.rs"]
mod tests;
