//! The bytes of a message: prost's, in gRPC's frames.

use std::marker::PhantomData;

use prost::Message;
use tonic::Status;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};

pub struct Prost<T, U>(PhantomData<(T, U)>);

impl<T, U> Default for Prost<T, U> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<T, U> Codec for Prost<T, U>
where
    T: Message + Send + 'static,
    U: Message + Default + Send + 'static,
{
    type Encode = T;
    type Decode = U;
    type Encoder = Written<T>;
    type Decoder = Read<U>;

    fn encoder(&mut self) -> Self::Encoder {
        Written(PhantomData)
    }

    fn decoder(&mut self) -> Self::Decoder {
        Read(PhantomData)
    }
}

pub struct Written<T>(PhantomData<T>);

impl<T: Message> Encoder for Written<T> {
    type Item = T;
    type Error = Status;

    fn encode(&mut self, item: T, to: &mut EncodeBuf<'_>) -> Result<(), Status> {
        item.encode(to)
            .map_err(|error| Status::internal(error.to_string()))
    }
}

pub struct Read<U>(PhantomData<U>);

impl<U: Message + Default> Decoder for Read<U> {
    type Item = U;
    type Error = Status;

    fn decode(&mut self, from: &mut DecodeBuf<'_>) -> Result<Option<U>, Status> {
        U::decode(from)
            .map(Some)
            .map_err(|error| Status::internal(error.to_string()))
    }
}
