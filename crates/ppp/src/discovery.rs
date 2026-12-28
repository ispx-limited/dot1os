//! The frames that find a provider (RFC 2516), and say how large a packet may be (RFC 4638).

pub const INITIATION: u8 = 0x09;
pub const OFFER: u8 = 0x07;
pub const REQUEST: u8 = 0x19;
pub const CONFIRMATION: u8 = 0x65;
pub const TERMINATION: u8 = 0xa7;

const SERVICE: u16 = 0x0101;
const PROVIDER: u16 = 0x0102;
const UNIQUE: u16 = 0x0103;
const COOKIE: u16 = 0x0104;
const RELAY: u16 = 0x0110;
const LARGEST: u16 = 0x0120;
/// A service that it does not have, a fault of its own, and any other fault.
const ERRORS: [u16; 3] = [0x0201, 0x0202, 0x0203];

pub type Mac = [u8; 6];
const EVERYBODY: Mac = [255; 6];

/// A frame, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub to: Mac,
    pub from: Mac,
    pub code: u8,
    pub session: u16,
    tags: Vec<(u16, Vec<u8>)>,
}

/// What a provider offered, as far as it has to be told it again.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub from: Mac,
    pub name: String,
    kept: Vec<(u16, Vec<u8>)>,
}

/// What a gateway asks for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wish {
    pub from: Mac,
    /// Any service, if it is empty.
    pub service: String,
    /// Any provider, if it is empty.
    pub provider: String,
    /// So that an answer is known to be ours.
    pub unique: [u8; 8],
    /// The largest packet of PPP, if it is more than 1492 bytes.
    pub largest: Option<u16>,
}

impl Frame {
    /// Reads a frame of this kind. A tag that is cut short spoils all of it.
    pub fn read(bytes: &[u8]) -> Option<Frame> {
        let head = bytes.get(..20)?;
        if head[12..15] != [0x88, 0x63, 0x11] {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([head[18], head[19]]));
        let mut rest = bytes.get(20..20 + length)?;
        let mut tags = Vec::new();
        // What follows the end of the list is nothing.
        while let [a, b, c, d, after @ ..] = rest {
            let (kind, length) = (u16::from_be_bytes([*a, *b]), usize::from(u16::from_be_bytes([*c, *d])));
            if kind == 0 {
                break;
            }
            tags.push((kind, after.get(..length)?.to_vec()));
            rest = &after[length..];
        }
        Some(Frame {
            to: head[..6].try_into().ok()?,
            from: head[6..12].try_into().ok()?,
            code: head[15],
            session: u16::from_be_bytes([head[16], head[17]]),
            tags,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = [self.to, self.from].concat();
        out.extend([0x88, 0x63, 0x11, self.code]);
        out.extend(self.session.to_be_bytes());
        let length = self.tags.iter().map(|(_, value)| 4 + value.len()).sum::<usize>();
        out.extend((length as u16).to_be_bytes());
        for (kind, value) in &self.tags {
            out.extend(kind.to_be_bytes());
            out.extend((value.len() as u16).to_be_bytes());
            out.extend(value);
        }
        out
    }

    /// Ends a session.
    pub fn end(from: Mac, to: Mac, session: u16) -> Frame {
        Frame { to, from, code: TERMINATION, session, tags: Vec::new() }
    }

    fn tag(&self, wanted: u16) -> Option<&[u8]> {
        self.tags.iter().find(|(kind, _)| *kind == wanted).map(|(_, value)| value.as_slice())
    }

    /// What the provider says is wrong.
    pub fn error(&self) -> Option<String> {
        let (_, text) = self.tags.iter().find(|(kind, _)| ERRORS.contains(kind))?;
        let text = String::from_utf8_lossy(text);
        let text = text.chars().filter(|letter| !letter.is_control()).take(120).collect::<String>();
        Some(if text.is_empty() { "it gave no reason".into() } else { text })
    }

    /// Whether the largest packet that we asked for is fine with the provider.
    pub fn agrees_to(&self, largest: Option<u16>) -> bool {
        largest.is_some_and(|largest| self.tag(LARGEST) == Some(&largest.to_be_bytes()))
    }
}

impl Wish {
    fn tags(&self) -> Vec<(u16, Vec<u8>)> {
        let mut tags = vec![(SERVICE, self.service.clone().into_bytes()), (UNIQUE, self.unique.to_vec())];
        tags.extend(self.largest.map(|largest| (LARGEST, largest.to_be_bytes().to_vec())));
        tags
    }

    pub fn initiation(&self) -> Frame {
        Frame { to: EVERYBODY, from: self.from, code: INITIATION, session: 0, tags: self.tags() }
    }

    /// Takes the offer if it is an answer to this, and what was wished for.
    pub fn offered(&self, frame: &Frame) -> Option<Offer> {
        // An address of a group is nobody's.
        let ours = self.is_answer(frame, OFFER) && frame.session == 0 && frame.from[0] & 1 == 0;
        let name = String::from_utf8_lossy(frame.tag(PROVIDER)?).into_owned();
        let has = frame.tags.iter().any(|(kind, value)| *kind == SERVICE && *value == self.service.as_bytes());
        let good = has && (self.provider.is_empty() || self.provider == name) && frame.error().is_none();
        let kept = frame.tags.iter().filter(|(kind, _)| [COOKIE, RELAY].contains(kind)).cloned().collect();
        (ours && good).then_some(Offer { from: frame.from, name, kept })
    }

    pub fn request(&self, offer: &Offer) -> Frame {
        let mut tags = self.tags();
        tags.extend(offer.kept.iter().cloned());
        Frame { to: offer.from, from: self.from, code: REQUEST, session: 0, tags }
    }

    /// Whether it is said to us, and about what we asked.
    pub fn is_answer(&self, frame: &Frame, code: u8) -> bool {
        frame.to == self.from && frame.code == code && frame.tag(UNIQUE) == Some(&self.unique)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const US: Mac = [2, 0xd1, 5, 0, 0, 1];
    pub const THEM: Mac = [2, 0xd1, 5, 0, 0, 9];

    /// What a provider says to a frame of ours.
    pub fn answer(asked: &[u8], code: u8, session: u16, more: &[(u16, &[u8])]) -> Vec<u8> {
        let asked = Frame::read(asked).unwrap();
        let mut tags = asked.tags;
        tags.extend(more.iter().map(|(kind, value)| (*kind, value.to_vec())));
        Frame { to: asked.from, from: THEM, code, session, tags }.write()
    }

    fn wish() -> Wish {
        Wish { from: US, unique: [7; 8], largest: Some(1500), ..Wish::default() }
    }

    /// RFC 2516, 5.1 to 5.4: one service, and what the provider gave is given back.
    #[test]
    fn an_offer_is_asked_for_with_what_it_said() {
        let sent = wish().initiation().write();
        assert_eq!((&sent[..6], &sent[12..18]), (&[255; 6][..], &[0x88, 0x63, 0x11, 9, 0, 0][..]));
        assert_eq!(sent[20..24], [1, 1, 0, 0], "any service");
        let more: [(u16, &[u8]); 4] = [(PROVIDER, b"bng"), (COOKIE, &[1, 2]), (RELAY, &[3]), (0x9999, &[4])];
        let offer = Frame::read(&answer(&sent, OFFER, 0, &more)).unwrap();
        let taken = wish().offered(&offer).unwrap();
        assert_eq!((taken.from, taken.name.as_str()), (THEM, "bng"));
        let request = wish().request(&taken);
        assert_eq!((request.to, request.code), (THEM, REQUEST));
        let kinds = request.tags.iter().map(|(kind, _)| *kind).collect::<Vec<_>>();
        assert_eq!(kinds, [SERVICE, UNIQUE, LARGEST, COOKIE, RELAY]);
        assert!(offer.agrees_to(Some(1500)) && !offer.agrees_to(Some(1600)) && !offer.agrees_to(None));
    }

    #[test]
    fn an_offer_that_is_not_ours_is_left() {
        let sent = wish().initiation().write();
        let named: [(u16, &[u8]); 1] = [(PROVIDER, b"bng")];
        let good = Frame::read(&answer(&sent, OFFER, 0, &named)).unwrap();
        assert!(wish().offered(&good).is_some());
        assert!(Wish { unique: [8; 8], ..wish() }.offered(&good).is_none(), "another question");
        assert!(Wish { from: THEM, ..wish() }.offered(&good).is_none(), "for somebody else");
        assert!(Wish { provider: "other".into(), ..wish() }.offered(&good).is_none());
        assert!(Wish { service: "tv".into(), ..wish() }.offered(&good).is_none());
        let bad = Frame::read(&answer(&sent, OFFER, 0, &[(PROVIDER, b"bng"), (0x0202, b"full\n")])).unwrap();
        assert_eq!((wish().offered(&bad), bad.error()), (None, Some("full".into())));
    }

    #[test]
    fn a_frame_that_is_cut_short_is_dropped() {
        let sent = wish().initiation().write();
        assert!((0..sent.len()).all(|length| Frame::read(&sent[..length]).is_none()));
        assert_eq!(Frame::read(&[&sent[..], &[0; 20]].concat()), Frame::read(&sent), "Ethernet fills it up");
        let mut bad = sent.clone();
        bad[23] = 200;
        assert_eq!(Frame::read(&bad), None);
    }
}
