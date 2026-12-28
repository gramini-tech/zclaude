//! One question to a time server (SNTP, RFC 4330 and 5905), and what several answers say together.
//! An answer is not signed, so one alone is never believed.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::task::JoinSet;

use crate::model::time::system_us;

const PORT: u16 = 123;
/// How long an answer may take, the server's address included.
const PATIENCE: Duration = Duration::from_secs(4);
const PACKET: usize = 48;
/// Version 4, from a client. The rest of a question is empty but for the cookie: it says nothing
/// about who asks.
const QUESTION: u8 = 0b00_100_011;
const SERVER: u8 = 4;
/// An answer less sure than this is of no use.
const VAGUE_US: i64 = 1_000_000;
/// From 1900, where the servers count from, to 1970.
const TO_1970: i64 = 2_208_988_800;
/// The servers' count of seconds begins anew in 2036.
const ERA: i64 = 1 << 32;

/// How far the right time is ahead of this machine's clock, and how sure that is, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub ahead: i64,
    pub within: i64,
}

impl Reading {
    /// Whether both can be true.
    const fn fits(&self, other: &Self) -> bool {
        self.ahead.abs_diff(other.ahead) <= (self.within + other.within).unsigned_abs()
    }
}

/// Ask every server, and take the surest answer that most of them bear out. One that is silent is not
/// waited for once more than half of all the servers are of one mind.
pub async fn ask_all(servers: &[String]) -> Option<Reading> {
    let mut asked = JoinSet::new();
    for server in servers {
        let server = server.clone();
        asked.spawn(async move {
            let answer = tokio::time::timeout(PATIENCE, ask(&server)).await;
            let answer = answer.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
            answer
                .inspect_err(|error| tracing::debug!(server, %error, "no time from this server"))
                .ok()
        });
    }
    let mut answers = vec![];
    while let Some(answer) = asked.join_next().await {
        answers.extend(answer.ok().flatten());
        if answers.len() * 2 > servers.len()
            && let Some(sure) = agreed(&answers, servers.len())
        {
            return Some(sure);
        }
    }
    agreed(&answers, answers.len())
}

/// The surest answer that more than half of `all`, and at least one other, bear out.
fn agreed(answers: &[Reading], all: usize) -> Option<Reading> {
    let borne_out = |one: &&Reading| {
        let count = answers.iter().filter(|other| one.fits(other)).count();
        count >= 2 && count * 2 > all
    };
    let sure = answers.iter().filter(borne_out);
    sure.min_by_key(|one| one.within).copied()
}

async fn ask(server: &str) -> io::Result<Reading> {
    let socket = socket_to(address(server).await?).await?;
    let mut cookie = [0; 8];
    getrandom::fill(&mut cookie).map_err(|error| io::Error::other(error.to_string()))?;
    let (sent, began) = (system_us(), Instant::now());
    socket.send(&question(cookie)).await?;
    let mut answer = [0; 512];
    loop {
        let length = socket.recv(&mut answer).await?;
        // By the clock that nobody sets: this machine's may be put right while the answer comes.
        let took = i64::try_from(began.elapsed().as_micros()).unwrap_or(i64::MAX);
        let answer = answer.get(..length).unwrap_or_default();
        if let Some(reading) = read(answer, cookie, sent, took) {
            break Ok(reading);
        }
    }
}

async fn socket_to(at: SocketAddr) -> io::Result<UdpSocket> {
    let here: SocketAddr = if at.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = UdpSocket::bind(here).await?;
    socket.connect(at).await?;
    Ok(socket)
}

/// `name`, or `name:port`.
async fn address(server: &str) -> io::Result<SocketAddr> {
    let found = if server.contains(':') {
        tokio::net::lookup_host(server).await?.next()
    } else {
        tokio::net::lookup_host((server, PORT)).await?.next()
    };
    found.ok_or_else(|| io::ErrorKind::NotFound.into())
}

fn question(cookie: [u8; 8]) -> [u8; PACKET] {
    let mut packet = [0; PACKET];
    if let Some(first) = packet.first_mut() {
        *first = QUESTION;
    }
    if let Some(end) = packet.last_chunk_mut() {
        *end = cookie;
    }
    packet
}

/// What an answer says; `None` for one that is not to this question, or of a server that does not
/// know the time itself. `sent` is when it was asked, by this machine's clock.
fn read(packet: &[u8], cookie: [u8; 8], sent: i64, took: i64) -> Option<Reading> {
    // Twelve numbers of 32 bits, some of them cut in two.
    let words: Vec<[u8; 4]> = packet.as_chunks().0.to_vec();
    let &[
        head,
        delay,
        spread,
        _,
        _,
        _,
        echo,
        echo_end,
        came,
        came_part,
        left,
        left_part,
    ] = words.first_chunk::<12>()?;
    let is_ours = [echo, echo_end].as_flattened() == cookie;
    let came = moment(came, came_part)?;
    let left = moment(left, left_part)?;
    let on_the_way = (took - (left - came)).max(0);
    let within = on_the_way / 2 + short(delay) / 2 + short(spread) + 1000;
    let is_sound = is_ours && knows(head) && left >= came && within <= VAGUE_US;
    let ahead = i64::midpoint(came - sent, left - (sent + took));
    is_sound.then_some(Reading { ahead, within })
}

/// Whether it is the answer of a server that is in time itself.
fn knows([first, stratum, ..]: [u8; 4]) -> bool {
    first >> 6 != 3 && first & 7 == SERVER && (1..=15).contains(&stratum)
}

fn number(bytes: [u8; 4]) -> i64 {
    i64::from(u32::from_be_bytes(bytes))
}

/// A moment, in microseconds since 1970; `None` for one that is not given.
fn moment(seconds: [u8; 4], part: [u8; 4]) -> Option<i64> {
    let (seconds, part) = (number(seconds), number(part));
    let era = if seconds < ERA / 2 { ERA } else { 0 };
    (seconds != 0).then_some((seconds + era - TO_1970) * 1_000_000 + ((part * 1_000_000) >> 32))
}

/// A stretch of time, of 16 bits for the seconds and 16 for their parts, in microseconds.
fn short(bytes: [u8; 4]) -> i64 {
    (number(bytes) * 1_000_000) >> 16
}

#[cfg(test)]
mod tests {
    use super::*;

    const COOKIE: [u8; 8] = *b"a cookie";
    /// 28 December 2026, 12:00 UTC.
    const NOON: i64 = 1_798_459_200_000_000;

    /// What a server says that got the question at `came` and answered 1 ms later.
    fn answer(cookie: [u8; 8], came: i64) -> [u8; PACKET] {
        let mut packet = [0; PACKET];
        packet[0] = 0b00_100_100;
        packet[1] = 2;
        packet[24..32].copy_from_slice(&cookie);
        for (at, us) in [(32, came), (40, came + 1000)] {
            let seconds = (us.div_euclid(1_000_000) + TO_1970) % ERA;
            let part = (us.rem_euclid(1_000_000) << 32) / 1_000_000 + 1;
            packet[at..at + 4].copy_from_slice(&u32::try_from(seconds).unwrap().to_be_bytes());
            packet[at + 4..at + 8].copy_from_slice(&u32::try_from(part).unwrap().to_be_bytes());
        }
        packet
    }

    #[test]
    fn an_answer_says_how_far_this_clock_is_off_and_how_sure_that_is() {
        let hour = 3_600_000_000;
        for (behind, sent) in [(hour, NOON), (-hour, NOON), (hour, 2_100_000_000_000_000)] {
            let packet = answer(COOKIE, sent + behind + 20_000);
            let read = read(&packet, COOKIE, sent, 41_000).unwrap();
            assert!((read.ahead - behind).abs() <= 1, "{read:?} of {behind}");
            assert_eq!(read.within, 21_000);
        }
    }

    #[test]
    fn what_is_no_answer_to_this_question_is_not_read() {
        let good = answer(COOKIE, NOON);
        assert!(read(&good, COOKIE, NOON, 9_000).is_some());
        assert!(
            read(&good, *b"another.", NOON, 9_000).is_none(),
            "another's"
        );
        assert!(read(&good[..40], COOKIE, NOON, 9_000).is_none(), "cut");
        for (at, value, why) in [
            (0, 0b11_100_100, "the server is not in time itself"),
            (0, 0b00_100_011, "a question"),
            (1, 0, "it is told to ask no more"),
            (1, 16, "no source"),
            (9, 200, "too vague"),
        ] {
            let mut bad = good;
            bad[at] = value;
            assert!(read(&bad, COOKIE, NOON, 9_000).is_none(), "{why}");
        }
    }

    #[test]
    fn one_answer_alone_is_not_believed_nor_one_against_the_others() {
        let says = |ahead, within| Reading { ahead, within };
        let (near, sure, liar) = (says(900, 500), says(700, 90), says(9_000_000, 10));
        let agreed = |answers: &[Reading]| agreed(answers, answers.len());
        assert_eq!(agreed(&[]), None);
        assert_eq!(agreed(&[sure]), None);
        assert_eq!(agreed(&[near, sure]), Some(sure));
        assert_eq!(agreed(&[near, sure, liar]), Some(sure));
        assert_eq!(agreed(&[sure, liar]), None);
        assert_eq!(agreed(&[near, sure, liar, liar]), None, "two against two");
    }

    #[tokio::test]
    async fn servers_are_asked_and_one_that_is_silent_does_not_matter() {
        let mut names = vec![];
        for is_silent in [false, false, true] {
            let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            names.push(server.local_addr().unwrap().to_string());
            tokio::spawn(async move {
                let mut asked = [0; PACKET];
                let (_, from) = server.recv_from(&mut asked).await.unwrap();
                assert_eq!(asked[1..40], [0; 39], "it says nothing about who asks");
                if is_silent {
                    // The question was heard, and the socket stays open without an answer.
                    return std::future::pending::<()>().await;
                }
                let cookie = *asked.last_chunk().unwrap();
                let forged = answer(COOKIE, NOON);
                server.send_to(&forged, from).await.unwrap();
                let right = answer(cookie, system_us() + 60_000_000);
                server.send_to(&right, from).await.unwrap();
            });
        }
        let began = Instant::now();
        let read = ask_all(&names).await.unwrap();
        assert!(began.elapsed() < PATIENCE / 2, "two of three are enough");
        assert!((read.ahead - 60_000_000).abs() < 1_000_000, "{read:?}");
    }
}
