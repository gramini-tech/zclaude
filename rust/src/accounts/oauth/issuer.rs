//! Who alone may answer a sign-in (RFC 9207), and an answer that comes from another machine.

use std::io::{Error, ErrorKind, Result, Write as _};
use std::net::{Ipv4Addr, TcpStream};

use url::Url;

/// The service that was asked. A redirect that names another one came from a page that was put
/// between.
#[derive(Debug, Clone)]
pub struct Issuer {
    pub name: String,
    /// It has said that it always names itself.
    pub is_named: bool,
}

impl Issuer {
    /// Whether the redirect `target` is an answer of this service.
    #[must_use]
    pub fn sent(&self, target: &str) -> bool {
        let query = target.split_once('?').map_or("", |(_, query)| query);
        let named = url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "iss");
        named.map_or(!self.is_named, |(_, name)| name == self.name)
    }
}

fn refused(why: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, why.to_owned())
}

/// Do what the browser could not: bring `pasted`, a code or the address that it ended on, to the
/// listener that waits for the sign-in at `asked`. What comes of it is told as with any answer.
pub fn bring(asked: &str, pasted: &str) -> Result<()> {
    let asked = Url::parse(asked).map_err(|e| refused(&e.to_string()))?;
    let back =
        way_back(&asked, pasted).ok_or_else(|| refused("this one is finished on its page"))?;
    let port = back.port().ok_or_else(|| refused("it waits nowhere"))?;
    let ask = format!(
        "GET {}?{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
        back.path(),
        back.query().unwrap_or_default()
    );
    let mut listener = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    listener.write_all(ask.as_bytes())?;
    // The page is for a browser; it is taken so that the listener can end.
    std::thread::spawn(move || std::io::copy(&mut listener, &mut std::io::sink()));
    Ok(())
}

/// The address on this machine that the sign-in at `asked` comes back to, with what was `pasted`.
fn way_back(asked: &Url, pasted: &str) -> Option<Url> {
    let of = |name: &str| {
        let mut pairs = asked.query_pairs();
        pairs.find_map(|(key, value)| (key == name).then(|| value.into_owned()))
    };
    let back = Url::parse(&of("redirect_uri")?).ok();
    let mut back = back.filter(|at| at.scheme() == "http")?;
    if let Ok(ended) = Url::parse(pasted) {
        back.set_query(ended.query());
    } else {
        let pairs = [("code", pasted), ("state", &of("state")?)];
        back.query_pairs_mut().clear().extend_pairs(pairs);
    }
    Some(back)
}
