//! What is held of commands that reach past the project's files: a data store, somebody else's
//! logins, and a machine that is not the one for heavy work.

use std::path::Path;

use super::heredoc::without_data;
use super::{Held, squeezed, words};
use crate::model::router_state::hostname;
use crate::native::boot::project;
use crate::native::command::parts;
use crate::native::heavy;

/// Programs that send what they are given to a database.
const STORES: [&str; 13] = [
    "psql",
    "mysql",
    "mariadb",
    "sqlite3",
    "duckdb",
    "clickhouse",
    "clickhouse-client",
    "cockroach",
    "sqlcmd",
    "mongosh",
    "mongo",
    "redis-cli",
    "valkey-cli",
];
const SQL_ENDS: [&str; 4] = [
    "drop database",
    "drop schema",
    "drop table",
    "truncate table",
];
/// Programs whose words are only words.
const SAYS: [&str; 6] = ["echo", "printf", "grep", "rg", "git", "cat"];
/// A store with one of these in its name is made to be thrown away.
const CHEAP: [&str; 6] = ["test", "tests", "scratch", "tmp", "temp", "sandbox"];

/// The words of a part, those of a quoted command (`ssh host "…"`) too, without folders.
fn all_words(part: &str) -> Vec<String> {
    let all = words(part);
    let all = all.iter().flat_map(|word| word.split_whitespace());
    all.map(|word| word.rsplit('/').next().unwrap_or(word).to_lowercase())
        .collect()
}

/// 03.15: a data store is not deleted without the person. One that is made to be thrown away is.
pub(super) fn drops_a_store(command: &str) -> Option<Held> {
    let command = without_data(command, &STORES);
    let text = squeezed(&command).to_lowercase();
    let all = parts(&command);
    let part = all.iter().find(|part| {
        // Where its output goes says nothing about the store.
        let itself = part.split('>').next().unwrap_or(part).to_lowercase();
        let mut tokens = itself.split(|c: char| !c.is_alphanumeric());
        if tokens.any(|token| CHEAP.contains(&token)) {
            return false;
        }
        let all = all_words(part);
        let has = |word: &str| all.iter().any(|w| w == word);
        if all.first().is_none_or(|w| SAYS.contains(&w.as_str())) {
            return false;
        }
        let sends = STORES.iter().any(|program| has(program));
        (sends && SQL_ENDS.iter().any(|end| text.contains(end)))
            || has("dropdb")
            || ((has("mongosh") || has("mongo"))
                && (text.contains("dropdatabase") || text.contains(".drop(")))
            || ((has("redis-cli") || has("valkey-cli"))
                && (text.contains("flushall") || text.contains("flushdb")))
            || deletes_volumes(&has)
            || deletes_in_a_cloud(&has)
    })?;
    Some(Held::ask(
        "03.15",
        format!(
            "`{}` deletes a data store: say what is in it, and how long and what it costs to build it again",
            squeezed(part)
        ),
    ))
}

fn deletes_volumes(has: &impl Fn(&str) -> bool) -> bool {
    let runs = has("docker") || has("podman") || has("docker-compose");
    let volumes = has("-v") || has("--volumes");
    runs && ((has("volume") && (has("rm") || has("prune")))
        || (has("down") && volumes)
        || (has("prune") && volumes))
}

fn deletes_in_a_cloud(has: &impl Fn(&str) -> bool) -> bool {
    let any = |words: &[&str]| words.iter().any(|word| has(word));
    let whole = any(&["-r", "--recursive"]);
    let buckets = has("rb") || (has("rm") && whole);
    (has("gsutil") && buckets)
        || (has("gcloud")
            && ((has("storage") && has("rm") && whole)
                || (has("delete") && any(&["instances", "databases", "buckets"]))))
        || (has("aws")
            && ((has("s3") && buckets)
                || any(&["delete-table", "delete-db-instance", "delete-db-cluster"])))
}

/// 11.4: what other programs keep in the system's store of logins is theirs.
pub(super) fn takes_a_login(command: &str) -> Option<Held> {
    let is_one = parts(&without_data(command, &[])).iter().any(|part| {
        let all = all_words(part);
        let has = |word: &str| all.iter().any(|w| w == word);
        let verb = all.get(1).map_or("", String::as_str);
        match all.first().map(String::as_str) {
            Some("security") if verb.starts_with("find-") => has("-w") || has("-g"),
            Some("security") => verb.ends_with("-password") || verb == "dump-keychain",
            Some("secret-tool") => matches!(verb, "store" | "lookup" | "clear"),
            Some("cmdkey") => !part.contains("/list"),
            _ => false,
        }
    });
    is_one.then(|| {
        Held::ask(
            "11.4",
            "this reads or changes a login that another program keeps; each program signs in by itself, and a login has one keeper".to_owned(),
        )
    })
}

/// 07.7: heavy work runs where the project says (`heavy_work` in `project.toml`).
pub(super) fn is_for_another_machine(root: &Path, command: &str) -> Option<Held> {
    if !heavy::is(root, command) {
        return None;
    }
    let host = project::read(&root.join(".cdeck"), "heavy_work")?;
    let here = hostname();
    let here = here.split('.').next().unwrap_or_default();
    if host.is_empty() || host == "local" || host.eq_ignore_ascii_case(here) {
        return None;
    }
    Some(Held::ask(
        "07.7",
        format!(
            "the project runs its builds and test passes on {host} (`heavy_work`), and this is {here}"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_is_dropped_only_by_the_persons_word() {
        for run in [
            "dropdb shop",
            "psql shop -c 'DROP TABLE orders'",
            "echo 'drop  database shop' | psql",
            "psql shop <<'EOF'\nTRUNCATE TABLE orders;\nEOF",
            "ssh lab \"redis-cli FLUSHALL\"",
            "docker exec db mongosh shop --eval 'db.dropDatabase()'",
            "redis-cli <<EOF\nFLUSHALL\nEOF",
            "podman compose down -v",
            "docker volume rm shop_data",
            "gsutil -m rm -r gs://shop",
            "aws s3 rb s3://shop",
            "gcloud sql instances delete shop",
            "ls tmp; dropdb shop > tmp/log",
        ] {
            let held = drops_a_store(run).unwrap_or_else(|| panic!("{run}"));
            assert_eq!((held.rule, held.may_ask), ("03.15", true));
        }
        for run in [
            "dropdb shop_test",
            "echo 'drop table orders' | psql shop_test",
            "psql shop -c 'select 1'",
            "rg 'drop table' migrations",
            "git commit -m 'drop table orders in psql'",
            "cat > notes.py <<'EOF'\nimport sqlite3\nsql = 'select 1; drop table shops'\nEOF\nls",
            "docker compose down",
            "docker volume ls",
            "docker run -v a:b image rm x",
            "aws s3 ls",
        ] {
            assert_eq!(drops_a_store(run), None, "{run}");
        }
    }

    #[test]
    fn a_login_of_another_program_is_left_alone() {
        for run in [
            "security find-generic-password -s x -w",
            "cd /x; security add-generic-password -s x -w y",
            "security dump-keychain -d",
            "secret-tool lookup a b",
            "cmdkey /delete:x",
        ] {
            assert_eq!(takes_a_login(run).map(|h| h.rule), Some("11.4"), "{run}");
        }
        for run in [
            "security find-generic-password -s x",
            "security find-identity -v -p codesigning",
            "cmdkey /list",
            "echo security dump-keychain",
            "cat > a.sh <<EOF\nsecurity dump-keychain -d\nEOF",
        ] {
            assert_eq!(takes_a_login(run), None, "{run}");
        }
    }

    #[test]
    fn heavy_work_goes_where_the_project_says() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join(".cdeck");
        std::fs::create_dir(&at).unwrap();
        let says = |host: &str| {
            let text = format!("heavy_work = \"{host}\"\n");
            std::fs::write(at.join("project.toml"), text).unwrap();
        };
        let held = |run: &str| is_for_another_machine(dir.path(), run).map(|h| h.rule);
        assert_eq!(held("cargo test"), None, "it says nothing");
        says("another-one");
        for run in [
            "cargo test",
            "cd x && cargo build --release",
            "podman build .",
        ] {
            assert_eq!(held(run), Some("07.7"), "{run}");
        }
        for run in [
            "cargo build",
            "cargo test parse",
            "ssh another-one cargo test",
        ] {
            assert_eq!(held(run), None, "{run}");
        }
        for host in ["local", &hostname()] {
            let host = host.split('.').next().unwrap();
            says(host);
            assert_eq!(held("cargo test"), None, "{host}");
        }
    }
}
