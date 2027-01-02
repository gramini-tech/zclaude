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
use crate::router::sessions::ground::CODE;
use crate::router::sessions::http::off;
use crate::router::sessions::projects::{self, Project};
use crate::session::ground::{Ground, Origin, project_of};

/// Where a team finds its project on the machine that it goes to.
#[derive(Debug)]
pub(super) struct Placed {
    pub ground: Ground,
    /// What is only here.
    pub note: Option<String>,
}

impl Placed {
    pub(super) const fn on(ground: Ground) -> Self {
        Self { ground, note: None }
    }

    fn at(project: String, from: Option<Origin>) -> Self {
        Self::on(Ground::Known { project, from })
    }

    /// Whether it has to be there already, since nothing says where it comes from.
    pub(super) const fn is_only_there(&self) -> bool {
        matches!(self.ground, Ground::Known { from: None, .. })
    }
}

/// The projects a machine named.
pub(super) fn projects_in(said: &Value) -> Vec<Project> {
    let all = said.get("projects").cloned().unwrap_or_default();
    serde_json::from_value(all).unwrap_or_default()
}

fn is_at(project: &Project, folder: &str) -> bool {
    project.path == Path::new(folder) || project.home.as_deref() == Some(folder)
}

/// The root of `project` on a machine that has the projects `theirs`; `None` where it is not there.
pub(super) fn root_there(project: &Project, theirs: &[Project]) -> Option<String> {
    let key = project.from.as_ref()?.key();
    let is_same = |one: &&Project| one.from.as_ref().is_some_and(|from| from.key() == key);
    theirs.iter().find(is_same).map(Project::root)
}

/// Where its root goes on a machine that does not have it: to the same place in the person's folder.
pub(super) fn root_to_be(project: &Project) -> String {
    let root = project.root();
    if project.home.is_some() {
        return root;
    }
    let name = project_of(Path::new(&root)).unwrap_or_default();
    format!("{CODE}/{name}")
}

/// Where `project` is, or goes, on a machine that has the projects `theirs`.
pub(super) fn place_of(project: &Project, theirs: &[Project]) -> Placed {
    let join = |root: String| match project.within.as_str() {
        "" => root,
        within => format!("{root}/{within}"),
    };
    let Some(from) = &project.from else {
        let there = project.home.clone();
        let whole = || project.path.to_string_lossy().into_owned();
        return Placed::at(there.unwrap_or_else(whole), None);
    };
    match root_there(project, theirs) {
        Some(root) => Placed::at(join(root), None),
        None => Placed::at(join(root_to_be(project)), Some(from.clone())),
    }
}

pub(super) async fn projects_at(
    router: &Arc<Router>,
    target: &Target,
) -> Result<Vec<Project>, ApiError> {
    if let Some(line) = &target.line {
        let said = line.call("GET", "projects", &Value::Null).await?;
        return Ok(projects_in(&said));
    }
    let sessions = Arc::clone(sessions_of(router)?);
    Ok(projects_in(&off(move || sessions.projects()).await?))
}

/// Where the repository at `address` is on `target`, or goes.
pub(super) async fn comes_from(
    router: &Arc<Router>,
    target: &Target,
    address: String,
) -> Result<Placed, ApiError> {
    let from = Origin {
        url: address,
        branch: None,
    };
    let theirs = projects_at(router, target).await?;
    let project = Project {
        path: PathBuf::from(format!("{CODE}/{}", from.name())),
        home: None,
        within: String::new(),
        from: Some(from),
    };
    Ok(place_of(&project, &theirs))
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
        let known = self.known_elsewhere(&target.id, |one| is_at(one, folder));
        let known = known.await;
        Ok(known.map_or(as_named, |(_, project)| place_of(&project, &theirs)))
    }

    /// The project `that` another machine than `but` has, and the machine.
    pub(super) async fn known_elsewhere(
        &self,
        but: &str,
        that: impl Fn(&Project) -> bool,
    ) -> Option<(String, Project)> {
        let lines: Vec<(String, Arc<Line>)> = {
            let state = self.state();
            let others = state.lines.iter().filter(|(id, _)| **id != *but);
            others
                .map(|(id, line)| (id.clone(), Arc::clone(line)))
                .collect()
        };
        for (id, line) in lines.iter().filter(|(_, line)| line.is_up()) {
            let said = line.call("GET", "projects", &Value::Null).await;
            let theirs = projects_in(&said.unwrap_or_default());
            if let Some(found) = theirs.into_iter().find(&that) {
                return Some((id.clone(), found));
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
        let place_of =
            |project: &Project, theirs: &[Project]| match super::place_of(project, theirs).ground {
                Ground::Known { project, from } => (project, from),
                other => unreachable!("{other:?}"),
            };
        assert_eq!(place_of(&web, &[same]), ("/srv/shop/web".into(), None));
        let (path, from) = place_of(&web, &[]);
        assert_eq!((path.as_str(), from), ("~/work/shop/web", web.from.clone()));
        let apart = project("/srv/shop", None, "", Some("https://example.com/a/shop"));
        assert_eq!(place_of(&apart, &[]).0, "~/code/shop");
        let plain = project("/Users/a/notes", Some("~/notes"), "", None);
        assert_eq!(place_of(&plain, &[web]), ("~/notes".into(), None));
    }
}
