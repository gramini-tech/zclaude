//! What another machine of the fleet may call here, over gRPC. Who calls is known by its line.

use std::pin::Pin;
use std::sync::Arc;

use futures_util::stream::{self, Stream};
use tonic::{Request, Response, Status, Streaming};

use super::Links;
use super::line::Line;
use super::share::pieces;
use crate::model::pool;
use crate::router::server::Router;
use crate::wire::made::fleet_server::Fleet;
use crate::wire::made::{
    Chunk, Entries, Hash, Head, NewTeam, Order, Outcome, Posts, Rows, Started,
};

pub struct Door {
    pub links: Arc<Links>,
    pub router: Arc<Router>,
    /// Who calls: the machine at the other end.
    pub line: Arc<Line>,
}

type Told<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;
type Answer<T> = Result<Response<T>, Status>;

#[tonic::async_trait]
impl Fleet for Door {
    type MurmurStream = Told<Rows>;
    type StoreStream = Told<Chunk>;
    type FileStream = Told<Chunk>;
    type ChatStream = Told<Posts>;

    async fn murmur(&self, asks: Request<Streaming<Rows>>) -> Answer<Told<Rows>> {
        Ok(Response::new(Box::pin(self.links.tells(asks.into_inner()))))
    }

    async fn send(&self, order: Request<Order>) -> Answer<Outcome> {
        let machine = self.line.peer();
        let taken = self
            .links
            .takes_letter(&self.router, &machine, order.into_inner());
        Ok(Response::new(taken.await?))
    }

    async fn start(&self, new: Request<NewTeam>) -> Answer<Started> {
        let machine = self.line.peer();
        let started = self
            .links
            .takes_team(&self.router, &machine, new.into_inner());
        Ok(Response::new(started.await?))
    }

    async fn arrive(&self, new: Request<NewTeam>) -> Answer<Started> {
        let machine = self.line.peer();
        let arrived = self
            .links
            .takes_in(&self.router, &machine, new.into_inner());
        Ok(Response::new(arrived.await?))
    }

    async fn change(&self, changed: Request<Entries>) -> Answer<Head> {
        let sealed = changed.into_inner().sealed.to_vec();
        let head = self.links.takes_changes(&self.router, sealed).await?;
        Ok(Response::new(head))
    }

    async fn store(&self, theirs: Request<Head>) -> Answer<Told<Chunk>> {
        let pieces = self.links.store_after(theirs.into_inner()).await?;
        Ok(Response::new(pieces))
    }

    async fn file(&self, asked: Request<Hash>) -> Answer<Told<Chunk>> {
        let given = self.links.gives(&asked.into_inner().sha256).await?;
        Ok(Response::new(given))
    }

    async fn chat(&self, asks: Request<Streaming<Posts>>) -> Answer<Told<Posts>> {
        let told = self.links.passes_on(asks.into_inner()).await?;
        Ok(Response::new(Box::pin(told)))
    }
}

impl Links {
    /// What another machine gets that has the version `theirs`.
    pub(super) async fn store_after(
        &self,
        theirs: Head,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<Chunk, Status>> + Send>>, Status> {
        let kept = self.kept().ok_or_else(|| Status::unavailable("no store"))?;
        let sealed = pool::blocking(move || kept.store.sealed()).await;
        let sealed = sealed.map_err(|trouble| Status::internal(trouble.to_string()))?;
        let is_same = sealed.head.sha256 == theirs.sha256;
        let told = if is_same { Vec::new() } else { pieces(sealed) };
        Ok(Box::pin(stream::iter(told.into_iter().map(Ok))))
    }

    /// Another machine brought its changes.
    pub(super) async fn takes_changes(
        self: &Arc<Self>,
        router: &Arc<Router>,
        sealed: Vec<u8>,
    ) -> Result<Head, Status> {
        let term = self.leads_at()?;
        let opened = self.with_store(router, move |store| store.received(&sealed));
        let changed = opened.await.map_err(Status::invalid_argument)?;
        let made = self.with_store(router, move |store| store.lead(term, changed));
        made.await.map_err(Status::internal)
    }

    /// The term in which this machine leads.
    fn leads_at(&self) -> Result<u64, Status> {
        let me = self.me().filter(|me| self.leader().as_ref() == Some(me));
        let term = me.and_then(|me| self.term_of(&me));
        term.ok_or_else(|| Status::failed_precondition("this machine does not lead"))
    }
}
