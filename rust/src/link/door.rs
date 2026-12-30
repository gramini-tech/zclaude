//! What another machine of the fleet may call here, over gRPC. Who calls is known by its line.

use std::pin::Pin;
use std::sync::Arc;

use futures_util::Stream;
use tonic::{Request, Response, Status, Streaming};

use super::Links;
use crate::wire::made::fleet_server::Fleet;
use crate::wire::made::{
    Chunk, Entries, Hash, Head, NewTeam, Order, Outcome, Posts, Rows, Started,
};

pub struct Door {
    pub links: Arc<Links>,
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

    async fn send(&self, _: Request<Order>) -> Answer<Outcome> {
        Err(Status::unimplemented(""))
    }

    async fn start(&self, _: Request<NewTeam>) -> Answer<Started> {
        Err(Status::unimplemented(""))
    }

    async fn change(&self, _: Request<Entries>) -> Answer<Head> {
        Err(Status::unimplemented(""))
    }

    async fn store(&self, _: Request<Head>) -> Answer<Told<Chunk>> {
        Err(Status::unimplemented(""))
    }

    async fn file(&self, _: Request<Hash>) -> Answer<Told<Chunk>> {
        Err(Status::unimplemented(""))
    }

    async fn chat(&self, _: Request<Streaming<Posts>>) -> Answer<Told<Posts>> {
        Err(Status::unimplemented(""))
    }
}
