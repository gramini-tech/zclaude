//! What a session is set with: the mode, as our gate judges by it and as the agent has one; the
//! model; and any option the agent listed. What the agent refused is told of in the log.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::Lead;
use crate::native::gate::mode::Mode;
use crate::session::event::Body;
use crate::session::handoff::MODE;
use crate::session::log::LogError;

/// A setting asked of the agent.
enum Setting {
    Model(String),
    Option { id: String, value: Value },
}

impl Lead {
    /// Set a session that the agent just opened to what this one was set to until now.
    pub(super) async fn set_anew(&mut self) -> Result<(), LogError> {
        let mut values = BTreeMap::new();
        for event in self.journal.events()? {
            if let Body::Set { values: more } = event.body {
                values.extend(more);
            }
        }
        self.set(values).await;
        Ok(())
    }

    pub(super) async fn set(&mut self, values: BTreeMap<String, Value>) {
        for (key, value) in values {
            let word = value.as_str().unwrap_or_default().to_owned();
            let outcome = match key.as_str() {
                MODE => {
                    // Ours is set whatever the agent does with its own.
                    if let Some(mode) = Mode::of(&word) {
                        self.cx.gate.set_mode(mode);
                    }
                    // Ours holds without it, so an agent that has none like it is no news.
                    let _ = self.set_choice(MODE, &word).await;
                    Ok(())
                }
                // It is set as the agent's session opens.
                _ if self.client.is_none() => Ok(()),
                "model" => self.set_model(&word).await,
                other => self.set_option(other, &value).await,
            };
            if let Err(why) = outcome
                && let Err(error) = self.tell(&key, &value, &why)
            {
                tracing::warn!(%error, "what the agent refused is lost");
            }
        }
    }

    async fn set_model(&mut self, model: &str) -> Result<(), String> {
        let listed = self
            .session
            .as_ref()
            .is_some_and(|session| session.info.models.iter().any(|one| one.id == model));
        if listed {
            return self.ask_agent(Setting::Model(model.to_owned())).await;
        }
        // Some offer the model as one choice among their options.
        self.set_choice("model", model).await
    }

    /// The agent's option of this category (mode, model), set to `word`.
    async fn set_choice(&mut self, category: &str, word: &str) -> Result<(), String> {
        let option = self.session.as_ref().and_then(|session| {
            session
                .info
                .options
                .iter()
                .find(|option| option.category.as_deref() == Some(category))
                .map(|option| option.id.clone())
        });
        let Some(option) = option else {
            return Err(format!("{} has no {category} to set", self.agent.row.name));
        };
        self.set_option(&option, &Value::String(word.to_owned()))
            .await
    }

    async fn set_option(&mut self, id: &str, value: &Value) -> Result<(), String> {
        let valid = self.session.as_ref().is_some_and(|session| {
            session.info.options.iter().any(|option| {
                option.id == id
                    && (option.choices.is_empty()
                        || option
                            .choices
                            .iter()
                            .any(|(one, _)| Value::String(one.clone()) == *value))
            })
        });
        if !valid {
            return Err(format!(
                "{} has no option {id} with that value",
                self.agent.row.name
            ));
        }
        self.ask_agent(Setting::Option {
            id: id.to_owned(),
            value: value.clone(),
        })
        .await
    }

    /// Ask the agent, and wait for its answer.
    async fn ask_agent(&mut self, setting: Setting) -> Result<(), String> {
        let (Some(client), Some(session)) = (&mut self.client, &self.session) else {
            return Err("no session is open yet; say something first".to_owned());
        };
        let asked = match setting {
            Setting::Model(model) => client.set_model(&session.id, &model).await,
            Setting::Option { id, value } => client.set_option(&session.id, &id, &value).await,
        };
        asked.map_err(|error| error.to_string())
    }

    fn tell(&self, key: &str, value: &Value, why: &str) -> Result<(), LogError> {
        self.journal
            .append(Body::Told {
                key: format!("set.{key}"),
                value: json!({ "value": value, "refused": why }),
                text: format!("{key} was not set: {why}"),
                quoted: None,
            })
            .map(|_| ())
    }
}
