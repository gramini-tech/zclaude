//! Which machine a session goes to, by where it is to work.

use std::sync::Arc;

use serde_json::Value;

use super::Links;
use super::placing::{Placed, comes_from, place_of, projects_at};
use super::start::{ANY, Target};
use crate::model::api::ApiError;
use crate::router::server::Router;
use crate::router::sessions::projects::Project;
use crate::session::ground::Ground;

/// A machine, and where the work is on it.
pub(super) struct Chosen {
    pub target: Target,
    pub placed: Placed,
    /// Its project has no remote that another machine could fetch it from.
    pub is_bound: bool,
}

/// Whether the machine of `row` can make what `ground` wants: a repository needs a sign-in there.
fn can_make(row: &Value, ground: &Ground) -> bool {
    let Ground::Folder {
        repository: Some(repository),
        ..
    } = ground
    else {
        return true;
    };
    let names = row.pointer("/is/github").and_then(Value::as_array);
    names.is_some_and(|names| names.iter().any(|name| *name == *repository.owner))
}

/// Whether `project` names one, where it is no folder.
fn is_name(project: &str) -> bool {
    !project.starts_with('~') && !project.contains(['/', '\\'])
}

fn is_called(project: &Project, name: &str) -> bool {
    project.path.file_name().is_some_and(|own| own == name)
}

impl Links {
    /// The machine that `at` means for work on `ground`, and where that is there.
    pub(super) async fn chosen(
        &self,
        router: &Arc<Router>,
        at: &str,
        ground: Ground,
    ) -> Result<Chosen, ApiError> {
        match ground {
            Ground::Known { project, .. } if project.trim().is_empty() => {
                Err(ApiError::invalid("Name the folder to work in."))
            }
            Ground::Known { project, .. } if is_name(&project) => {
                self.by_name(router, at, &project).await
            }
            Ground::Known { project, .. } => self.by_folder(router, at, project.trim()).await,
            Ground::Address { address } => {
                let target = self.target(at, |_| true)?;
                let placed = comes_from(router, &target, address).await?;
                Ok(Chosen {
                    target,
                    placed,
                    is_bound: false,
                })
            }
            ground => Ok(Chosen {
                target: self.target(at, |row| can_make(row, &ground))?,
                placed: Placed::on(ground),
                is_bound: false,
            }),
        }
    }

    async fn by_folder(
        &self,
        router: &Arc<Router>,
        at: &str,
        folder: &str,
    ) -> Result<Chosen, ApiError> {
        let here = self.project_here(folder).await?;
        // Nothing to clone from: it can only work where it is.
        let is_bound = here.as_ref().is_some_and(|project| project.from.is_none());
        let at = if is_bound && at == ANY { "" } else { at };
        let target = self.target(at, |_| true)?;
        let placed = self.place(router, &target, here.as_ref(), folder).await?;
        Ok(Chosen {
            target,
            placed,
            is_bound,
        })
    }

    /// The project called `name`, as the machine that has it calls it.
    async fn by_name(
        &self,
        router: &Arc<Router>,
        at: &str,
        name: &str,
    ) -> Result<Chosen, ApiError> {
        let here = projects_at(router, &Target::this()).await?;
        if let Some(project) = here.iter().find(|one| is_called(one, name)) {
            let folder = project.path.to_string_lossy();
            return self.by_folder(router, at, &folder).await;
        }
        let found = self.known_elsewhere("", |one| is_called(one, name)).await;
        let found = found.ok_or_else(|| {
            ApiError::not_found(format!("No machine has a project called {name:?}."))
        })?;
        self.held_elsewhere(router, at, found).await
    }

    /// Work on a project that only the machine `holder` has.
    async fn held_elsewhere(
        &self,
        router: &Arc<Router>,
        at: &str,
        (holder, project): (String, Project),
    ) -> Result<Chosen, ApiError> {
        let is_bound = project.from.is_none();
        let at = if is_bound && at == ANY { &holder } else { at };
        let target = self.target(at, |_| true)?;
        let theirs = projects_at(router, &target).await?;
        Ok(Chosen {
            placed: place_of(&project, &theirs),
            target,
            is_bound,
        })
    }
}
