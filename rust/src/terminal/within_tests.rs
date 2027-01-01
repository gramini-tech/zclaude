use super::*;
use crate::terminal::testkit::sudo_in;

/// This test program as the first one of a terminal. What starts it (`testkit`) names the `sudo` and the
/// socket last.
#[test]
#[ignore = "it is started by other tests"]
fn be_the_first_program() {
    let args: Vec<String> = std::env::args().collect();
    let [.., sudo, socket] = &args[..] else {
        return;
    };
    if !Path::new(socket).is_absolute() {
        return;
    }
    let run = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let holder = nix::unistd::getppid().as_raw();
    let code = run.block_on(here(Path::new(socket), holder, Path::new(sudo)));
    std::process::exit(code.unwrap());
}

fn start(script: &str, waits: bool) -> Start {
    Start {
        argv: ["bash", "-c", script].map(str::to_owned).into(),
        folder: "/".into(),
        waits,
    }
}

/// Both ends, each of which takes this test for the other one.
async fn both(dir: &Path) -> (Lead, tokio::task::JoinHandle<Result<i32>>) {
    let (sudo, me) = (sudo_in(dir), std::process::id());
    let door = Door::open().unwrap();
    let socket = door.at();
    let runs = tokio::spawn(async move { here(&socket, me.cast_signed(), &sudo).await });
    (door.lets_in(me).await.unwrap(), runs)
}

#[tokio::test]
async fn a_command_waits_for_the_password_and_gives_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let (mut lead, runs) = both(dir.path()).await;
    let ran = dir.path().join("ran");
    let script = format!("touch {}; exit 7", ran.display());
    assert_eq!(lead.starts(start(&script, true)).await.unwrap(), Lock::Shut);
    assert_eq!(lead.unlocks(None).await.unwrap(), Lock::Shut);
    let wrong = lead.unlocks(Some("wrong".to_owned())).await.unwrap();
    let why = "1 incorrect password attempt".to_owned();
    assert_eq!(wrong, Lock::Refused(why));
    assert!(!ran.exists(), "not a word of it ran");
    let right = lead.unlocks(Some("right".to_owned())).await.unwrap();
    assert_eq!(right, Lock::Open);
    assert_eq!(runs.await.unwrap().unwrap(), 7);
    assert!(ran.exists());
}

#[tokio::test]
async fn one_that_needs_no_password_starts_at_once_and_a_shell_can_be_unlocked_later() {
    let dir = tempfile::tempdir().unwrap();
    let (mut lead, runs) = both(dir.path()).await;
    let wait = format!(
        "while [ ! -e {}/open ]; do sleep 0.02; done; exit 3",
        dir.path().display()
    );
    assert_eq!(lead.starts(start(&wait, false)).await.unwrap(), Lock::Open);
    assert_eq!(lead.unlocks(None).await.unwrap(), Lock::Shut);
    let right = lead.unlocks(Some("right".to_owned())).await.unwrap();
    assert_eq!(right, Lock::Open);
    assert_eq!(runs.await.unwrap().unwrap(), 3);

    let (mut lead, runs) = both(dir.path()).await;
    assert_eq!(
        lead.starts(start("exit 4", true)).await.unwrap(),
        Lock::Open
    );
    assert_eq!(runs.await.unwrap().unwrap(), 4);
}

#[tokio::test]
async fn nobody_else_gets_the_password_and_nobody_else_is_obeyed() {
    let door = Door::open().unwrap();
    let (socket, folder) = (door.at(), door.folder.clone());
    let near = UnixStream::connect(&socket).await.unwrap();
    let (far, _) = door.listener.accept().await.unwrap();
    assert!(Side::with(1, near).is_none());
    assert!(Side::with(1, far).is_none());
    drop(door);
    assert!(!folder.exists());
}
