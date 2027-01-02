//! One page that looks at a terminal: what it types counts once, and it is shown no more than it takes.

use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, Stream, StreamExt as _, TryStreamExt as _};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, timeout_at};
use tonic::Status;

use super::drawing::BEHIND;
use super::held::Terminal;
use super::locked;
use crate::wire::made::{Drawn, Size, Typed, View, typed};

/// What is drawn within this time goes out together, unless it follows a key.
const PACE: Duration = Duration::from_millis(50);

/// What one page has been told and has said.
struct Page {
    viewer: String,
    /// Everything before this byte is on the page.
    seen: watch::Sender<u64>,
    /// A key was typed: what comes of it is not kept waiting.
    hurry: Notify,
    size: std::sync::Mutex<Size>,
}

/// What a page was told last of what changes beside the drawing.
#[derive(Default, PartialEq, Clone, Copy)]
pub(super) struct Beside {
    pub taken: u64,
    pub ended: Option<i32>,
    pub size: Option<Size>,
}

/// Serve one page, until it goes or has been shown the end.
pub(super) async fn look(
    terminal: &Arc<Terminal>,
    mut typed: impl Stream<Item = Result<Typed, Status>> + Unpin + Send,
    to: mpsc::Sender<Drawn>,
) -> Option<()> {
    let first = typed.next().await?.ok()?;
    let typed::Is::View(View {
        viewer,
        after,
        size,
    }) = first.is?
    else {
        return None;
    };
    let size = size.unwrap_or_default();
    let page = Page {
        viewer,
        seen: watch::Sender::new(after),
        hurry: Notify::new(),
        size: size.into(),
    };
    let _looks = terminal.looked_at(size);
    tokio::select! {
        heard = page.hears(terminal, typed) => heard,
        shown = page.is_shown(terminal, after, &to) => shown,
        () = to.closed() => None,
    }
}

impl Page {
    async fn hears(
        &self,
        terminal: &Terminal,
        mut typed: impl Stream<Item = Result<Typed, Status>> + Unpin,
    ) -> Option<()> {
        loop {
            match typed.next().await?.ok()?.is? {
                typed::Is::Keys(keys) => {
                    self.hurry.notify_one();
                    let size = *locked(&self.size);
                    terminal.types(&self.viewer, keys, size).await?;
                }
                typed::Is::Size(size) => {
                    *locked(&self.size) = size;
                    terminal.is_resized(Some(&self.viewer), size);
                }
                typed::Is::Seen(at) => {
                    self.seen.send_replace(at);
                }
                // That is said once.
                typed::Is::View(_) => return None,
            }
        }
    }

    /// What the page is shown next, as soon as there is something and it has taken enough of the rest.
    async fn next(&self, terminal: &Terminal, at: u64, told: Beside) -> Option<(Drawn, Beside)> {
        // Nothing comes after the end.
        told.ended.is_none().then_some(())?;
        let (mut moved, mut seen) = (terminal.moved(), self.seen.subscribe());
        loop {
            moved.borrow_and_update();
            let has_room = at.saturating_sub(*seen.borrow_and_update()) < BEHIND;
            let next = has_room.then(|| terminal.next(&self.viewer, at, told));
            if let Some(next) = next.flatten() {
                return Some(next);
            }
            tokio::select! {
                moved = moved.changed() => moved.ok()?,
                seen = seen.changed() => seen.ok()?,
            }
        }
    }

    async fn is_shown(
        &self,
        terminal: &Terminal,
        after: u64,
        to: &mpsc::Sender<Drawn>,
    ) -> Option<()> {
        let shown = stream::unfold((after, Beside::default()), |(at, told)| async move {
            let (drawn, now) = self.next(terminal, at, told).await?;
            let end = drawn.end;
            Some((drawn, (end, now)))
        });
        let sends = async |drawn| {
            let sent = to.send(drawn).await;
            let _ = timeout_at(Instant::now() + PACE, self.hurry.notified()).await;
            sent
        };
        shown.map(Ok).try_for_each(sends).await.ok()
    }
}
