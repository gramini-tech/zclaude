//! 32 bytes as text that names what it is and shows a slip of the pen
//! ([BIP 173](https://github.com/bitcoin/bips/blob/master/bip-0173.mediawiki)).

const LETTERS: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const CHECK: usize = 6;

fn step(sum: u32, value: u8) -> u32 {
    const TURNS: [u32; 5] = [
        0x3b6a_57b2,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ];
    let top = sum >> 25;
    let sum = (sum & 0x1ff_ffff) << 5 ^ u32::from(value);
    let mix = |sum, (at, turn): (usize, &u32)| sum ^ if top >> at & 1 == 1 { *turn } else { 0 };
    TURNS.iter().enumerate().fold(sum, mix)
}

fn sum(kind: &str, values: &[u8]) -> u32 {
    let high = kind.bytes().map(|b| b >> 5);
    let low = kind.bytes().map(|b| b & 31);
    let all = high.chain([0]).chain(low).chain(values.iter().copied());
    all.fold(1, step)
}

/// Its last eight bits.
const fn low(number: u32) -> u8 {
    let [_, _, _, low] = number.to_be_bytes();
    low
}

/// Groups of `from` bits as groups of `to` bits. `None` where what is left over is no filling.
pub(super) fn regroup(values: &[u8], from: u32, to: u32, fill: bool) -> Option<Vec<u8>> {
    let (mut held, mut bits, mut out) = (0_u32, 0, Vec::new());
    for value in values {
        held = (held << from | u32::from(*value)) & 0xfff;
        bits += from;
        while bits >= to {
            bits -= to;
            out.push(low((held >> bits) & ((1 << to) - 1)));
        }
    }
    let left = (held << (to - bits)) & ((1 << to) - 1);
    if fill && bits > 0 {
        out.push(low(left));
    }
    (fill || (bits < from && left == 0)).then_some(out)
}

pub fn encode(kind: &str, bytes: &[u8; 32]) -> String {
    let mut values = regroup(bytes, 8, 5, true).unwrap_or_default();
    let open = [values.as_slice(), &[0; CHECK]].concat();
    let sum = sum(kind, &open) ^ 1;
    values.extend((0..CHECK).map(|at| low(sum >> (5 * (CHECK - 1 - at)) & 31)));
    let letters = values.iter().filter_map(|v| LETTERS.get(usize::from(*v)));
    format!(
        "{kind}1{}",
        letters.map(|b| char::from(*b)).collect::<String>()
    )
}

/// The groups of five bits that `text` stands for, its check among them.
fn groups_of(kind: &str, text: &str) -> Option<Vec<u8>> {
    let letters = text.strip_prefix(kind)?.strip_prefix('1')?.bytes();
    let group = |b: u8| u8::try_from(LETTERS.iter().position(|letter| *letter == b)?).ok();
    letters.map(group).collect()
}

pub fn decode(kind: &str, text: &str) -> Option<[u8; 32]> {
    let groups = groups_of(kind, text).filter(|groups| sum(kind, groups) == 1)?;
    let (body, _) = groups.split_last_chunk::<CHECK>()?;
    regroup(body, 5, 8, false)?.try_into().ok()
}
