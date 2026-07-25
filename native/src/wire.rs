use std::io;

pub(crate) const MAGIC: [u8; 4] = *b"LPGN";
pub(crate) const VERSION: u16 = 1;
pub(crate) const HEADER_LEN: usize = 12;
pub(crate) const MAX_FRAME_LEN: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub(crate) enum Kind {
    Admit = 1,
    Admitted = 2,
    ExecuteStartup = 3,
    ExecuteProtocol = 4,
    ExecuteShutdown = 5,
    Retry = 6,
    Cancel = 7,
    Shutdown = 8,
    Accepted = 9,
    Completed = 10,
    Retaining = 11,
    Indeterminate = 12,
    Recover = 13,
    Refused = 14,
    WorkerCommand = 15,
    WorkerCompletion = 16,
    WorkerRefusal = 17,
    Quarantine = 18,
    WorkerOutput = 19,
}

impl TryFrom<u16> for Kind {
    type Error = io::Error;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        let kind = match value {
            1 => Self::Admit,
            2 => Self::Admitted,
            3 => Self::ExecuteStartup,
            4 => Self::ExecuteProtocol,
            5 => Self::ExecuteShutdown,
            6 => Self::Retry,
            7 => Self::Cancel,
            8 => Self::Shutdown,
            9 => Self::Accepted,
            10 => Self::Completed,
            11 => Self::Retaining,
            12 => Self::Indeterminate,
            13 => Self::Recover,
            14 => Self::Refused,
            15 => Self::WorkerCommand,
            16 => Self::WorkerCompletion,
            17 => Self::WorkerRefusal,
            18 => Self::Quarantine,
            19 => Self::WorkerOutput,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown frame kind",
                ));
            }
        };
        Ok(kind)
    }
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) kind: Kind,
    pub(crate) payload: Vec<u8>,
}

impl Frame {
    pub(crate) fn new(kind: Kind, payload: Vec<u8>) -> io::Result<Self> {
        if payload.len() > MAX_FRAME_LEN - HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame exceeds bound",
            ));
        }
        Ok(Self { kind, payload })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&VERSION.to_be_bytes());
        bytes.extend_from_slice(&(self.kind as u16).to_be_bytes());
        bytes.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&self.payload);
        bytes
    }

    pub(crate) fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < HEADER_LEN || bytes.len() > MAX_FRAME_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid frame length",
            ));
        }
        if bytes[..4] != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid frame magic",
            ));
        }
        if u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported schema version",
            ));
        }
        let kind = Kind::try_from(u16::from_be_bytes([bytes[6], bytes[7]]))?;
        let len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        if len != bytes.len() - HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "frame length mismatch",
            ));
        }
        Ok(Self {
            kind,
            payload: bytes[HEADER_LEN..].to_vec(),
        })
    }
}

pub(crate) fn encode_u64_pair(first: u64, second: u64, tail: &[u8]) -> io::Result<Vec<u8>> {
    if tail.len() > MAX_FRAME_LEN - HEADER_LEN - 16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload exceeds bound",
        ));
    }
    let mut payload = Vec::with_capacity(16 + tail.len());
    payload.extend_from_slice(&first.to_be_bytes());
    payload.extend_from_slice(&second.to_be_bytes());
    payload.extend_from_slice(tail);
    Ok(payload)
}

pub(crate) fn decode_u64_pair(payload: &[u8]) -> io::Result<(u64, u64, &[u8])> {
    if payload.len() < 16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "correspondence payload too short",
        ));
    }
    let first = u64::from_be_bytes(payload[..8].try_into().expect("fixed slice"));
    let second = u64::from_be_bytes(payload[8..16].try_into().expect("fixed slice"));
    Ok((first, second, &payload[16..]))
}
