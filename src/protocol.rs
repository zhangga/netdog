use std::fmt;

const MAGIC: [u8; 4] = *b"NDOG";
pub const PROTOCOL_VERSION: u8 = 1;
pub const PACKET_LEN: usize = 72;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PacketKind {
    Hello = 1,
    Challenge = 2,
    Probe = 3,
    Reply = 4,
}

impl TryFrom<u8> for PacketKind {
    type Error = DecodeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Hello),
            2 => Ok(Self::Challenge),
            3 => Ok(Self::Probe),
            4 => Ok(Self::Reply),
            other => Err(DecodeError::UnknownKind(other)),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Packet {
    pub kind: PacketKind,
    pub session_id: [u8; 16],
    pub sequence: u64,
    pub nonce: [u8; 16],
    pub cookie_epoch: u32,
    pub cookie: [u8; 16],
}

impl Packet {
    pub fn encode(&self) -> [u8; PACKET_LEN] {
        let mut bytes = [0_u8; PACKET_LEN];
        bytes[0..4].copy_from_slice(&MAGIC);
        bytes[4] = PROTOCOL_VERSION;
        bytes[5] = self.kind as u8;
        bytes[8..24].copy_from_slice(&self.session_id);
        bytes[24..32].copy_from_slice(&self.sequence.to_be_bytes());
        bytes[32..48].copy_from_slice(&self.nonce);
        bytes[48..52].copy_from_slice(&self.cookie_epoch.to_be_bytes());
        bytes[52..68].copy_from_slice(&self.cookie);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() != PACKET_LEN {
            return Err(DecodeError::InvalidLength(bytes.len()));
        }
        if bytes[0..4] != MAGIC {
            return Err(DecodeError::InvalidMagic);
        }
        if bytes[4] != PROTOCOL_VERSION {
            return Err(DecodeError::UnsupportedVersion(bytes[4]));
        }
        if bytes[6..8] != [0, 0] || bytes[68..72] != [0; 4] {
            return Err(DecodeError::InvalidReserved);
        }

        Ok(Self {
            kind: PacketKind::try_from(bytes[5])?,
            session_id: bytes[8..24].try_into().expect("fixed packet slice"),
            sequence: read_u64(bytes, 24),
            nonce: bytes[32..48].try_into().expect("fixed packet slice"),
            cookie_epoch: read_u32(bytes, 48),
            cookie: bytes[52..68].try_into().expect("fixed packet slice"),
        })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("validated packet length"),
    )
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("validated packet length"),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodeError {
    InvalidLength(usize),
    InvalidMagic,
    UnsupportedVersion(u8),
    UnknownKind(u8),
    InvalidReserved,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength(length) => write!(f, "invalid packet length: {length}"),
            Self::InvalidMagic => write!(f, "invalid packet magic"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported protocol version: {version}")
            }
            Self::UnknownKind(kind) => write!(f, "unknown packet kind: {kind}"),
            Self::InvalidReserved => write!(f, "reserved packet bytes must be zero"),
        }
    }
}

impl std::error::Error for DecodeError {}
