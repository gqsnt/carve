//! Only a server rejection has a wire code. Timeouts and identity checks
//! are local outcomes and cannot be triggered by choosing display text.
use super::Text;
use std::{fmt, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RejectReason {
    Other = 0,
    UpgradeRequired = 1,
    MapMismatch = 2,
    ServerFull = 3,
    RateLimited = 4,
    AuthRequired = 5,
    AuthExpired = 6,
    AuthRevoked = 7,
    Banned = 8,
    InvalidSession = 9,
    HubIdentityMismatch = 10,
}

impl RejectReason {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }
    pub const fn from_wire_id(code: u8) -> Self {
        match code {
            1 => Self::UpgradeRequired,
            2 => Self::MapMismatch,
            3 => Self::ServerFull,
            4 => Self::RateLimited,
            5 => Self::AuthRequired,
            6 => Self::AuthExpired,
            7 => Self::AuthRevoked,
            8 => Self::Banned,
            9 => Self::InvalidSession,
            10 => Self::HubIdentityMismatch,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rejection {
    pub reason: RejectReason,
    pub text: Text,
}

#[derive(Debug)]
pub enum NetError {
    Rejected { reason: RejectReason, text: Text },
    TimedOut,
    HubIdentityMismatch,
    UnsignedOffer,
    Io(io::Error),
    Protocol(anyhow::Error),
}
impl From<Rejection> for NetError {
    fn from(value: Rejection) -> Self {
        Self::Rejected {
            reason: value.reason,
            text: value.text,
        }
    }
}
impl From<io::Error> for NetError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
impl From<anyhow::Error> for NetError {
    fn from(err: anyhow::Error) -> Self {
        match err.downcast::<Self>() {
            Ok(net) => net,
            Err(err) => match err.downcast::<io::Error>() {
                Ok(io) => Self::Io(io),
                Err(err) => Self::Protocol(err),
            },
        }
    }
}
impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected { reason, text } if text.is_empty() => {
                write!(f, "server declined connection • {reason:?}")
            }
            Self::Rejected { text, .. } => write!(f, "server declined connection • {text}"),
            Self::TimedOut => f.write_str("server timed out"),
            Self::HubIdentityMismatch => f.write_str("Hub identity does not match the trusted key"),
            Self::UnsignedOffer => f.write_str("Hub did not sign the offer"),
            Self::Io(e) => e.fmt(f),
            Self::Protocol(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for NetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Protocol(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

impl RejectReason {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Other => "join declined",
            Self::UpgradeRequired => "Upgrade Carve • this server requires CRV20 + CRS2",
            Self::MapMismatch => "Map revision or collision mismatch",
            Self::ServerFull => "Server full",
            Self::RateLimited => "Too many requests, try again shortly",
            Self::AuthRequired => "certificate required",
            Self::AuthExpired => "credential expired or outside its validity window",
            Self::AuthRevoked => "credential revoked",
            Self::Banned => "account or network banned",
            Self::InvalidSession => "invalid session, reconnect to play",
            Self::HubIdentityMismatch => "Hub identity changed",
        }
    }
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for RejectReason {}
