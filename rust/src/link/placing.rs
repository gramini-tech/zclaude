//! Where the project of a team is, or goes, on the machine that the team works on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::Links;
use super::letters::sessions_of;
use super::line::Line;
use super::start::Target;
use crate::model::api::ApiError;
use crate::router::server::Router;
use crate::router::sessions::http::off;
use crate::router::sessions::projects::{self, Origin, Project};

/// Where a team finds its project on the machine that it goes to.
pub(super) struct Placed {
    pub cwd: String,
    /// Where it is cloned from, if it is not there.
    pub from: Option<Origin>,
    /// What is only here.
    pub note: Option<String>,
}

impl Placed {
    const fn at(cwd: String, from: Option<Origin>) -> Self {
        let note = None;
        Self { cwd, from, note }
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
fn place_of(project: &Project, theirs: &[Project]) -> Placed {
    let join = |root: String| match project.within.as_str() {
        "" => root,
        within => format!("{root}/{within}"),
    };
    let Some(from) = &project.from else {
        let there = project.home.clone();
        let whole = || project.path.to_string_lossy().into_owned();
        return Placed::at(there.unwrap_or_else(whole), None);
    };
    let same = theirs
        .iter()
        .find(|one| one.from.as_ref().is_some_and(|f| f.key() == from.key()));
    match same {
        Some(one) => Placed::at(join(one.root()), None),
        None => Placed::at(join(project.root()), Some(from.clone())),
    }
}

async fn projects_at(router: &Arc<Router>, target: &Target) -> Result<Vec<Project>, ApiError> {
    if let Some(line) = &target.line {
        let said = line.call("GET", "projects", &Value::Null).await?;
        return Ok(projects_in(&said));
    }
    let sessions = Arc::clone(sessions_of(router)?);
    Ok(projects_in(&off(move || sessions.projects()).await?))
}

impl Links {
    pub(super) async fn project_here(&self, folder: &str) -> Result<Option<Project>, ApiError> {
        let (env, folder) = (self.env.clone(), PathBuf::from(folder));
        off(move || Ok(projects::of(&projects::whole(&env, &folder), &env))).await
    }

    /// Where the project in `folder`, as it is called here, is or goes on `target`.
    pub(super) async fn placed(
        &self,
        router: &Arc<Router>,
        target: &Target,
        folder: &str,
    ) -> Result<Placed, ApiError> {
        let here = self.project_here(folder).await?;
        self.place(router, target, here.as_ref(), folder).await
    }

    /// The same, where the project is known already; `None`: `folder` is in none here.
    pub(super) async fn place(
        &self,
        router: &Arc<Router>,
        target: &Target,
        here: Option<&Project>,
        folder: &str,
    ) -> Result<Placed, ApiError> {
        match here {
            Some(_) if target.line.is_none() => Ok(Placed::at(folder.to_owned(), None)),
            Some(project) => {
                let theirs = projects_at(router, target).await?;
                let path = project.path.clone();
                let only = off(move || Ok(projects::only_here(&path))).await?;
                let without =
                    |what| format!("{} works without what is only here: {what}.", target.label);
                Ok(Placed {
                    note: only.map(without),
                    ..place_of(project, &theirs)
                })
            }
            None => self.place_unknown(router, target, folder).await,
        }
    }

    /// Where a folder that is no project here is on `target`. Unknown there too: a machine that
    /// knows it says where it comes from.
    async fn place_unknown(
        &self,
        router: &Arc<Router>,
        target: &Target,
        folder: &str,
    ) -> Result<Placed, ApiError> {
        let theirs = projects_at(router, target).await?;
        let as_named = Placed::at(folder.to_owned(), None);
        if theirs.iter().any(|one| is_at(one, folder)) {
            return Ok(as_named);
        }
        let known = self.known_elsewhere(target, folder).await;
        Ok(known.map_or(as_named, |project| place_of(&project, &theirs)))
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_goes_where_it_is_already_else_to_the_same_place_from_its_remote() {
        let project = |path: &str, home: Option<&str>, within: &str, url: Option<&str>| Project {
            path: path.into(),
            home: home.map(Into::into),
            within: within.into(),
            from: url.map(|url| Origin {
                url: url.into(),
                branch: Some("main".into()),
            }),
        };
        let web = project(
            "/Users/a/work/shop/web",
            Some("~/work/shop/web"),
            "web",
            Some("git@example.com:a/shop.git"),
        );
        let same = project("/srv/shop", None, "", Some("https://example.com/a/shop"));
        let place_of = |project: &Project, theirs: &[Project]| {
            let Placed { cwd, from, .. } = super::place_of(project, theirs);
            (cwd, from)
        };
        assert_eq!(place_of(&web, &[same]), ("/srv/shop/web".into(), None));
        let (path, from) = place_of(&web, &[]);
        assert_eq!((path.as_str(), from), ("~/work/shop/web", web.from.clone()));
        let plain = project("/Users/a/notes", Some("~/notes"), "", None);
        assert_eq!(place_of(&plain, &[web]), ("~/notes".into(), None));
    }
}
