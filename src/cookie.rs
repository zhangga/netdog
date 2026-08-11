use std::net::{IpAddr, SocketAddr};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::protocol::PROTOCOL_VERSION;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct CookieKey([u8; 32]);

impl CookieKey {
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self(key)
    }

    pub fn issue(&self, source: SocketAddr, session_id: &[u8; 16], epoch: u32) -> [u8; 16] {
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("HMAC accepts any key length");
        mac.update(&[PROTOCOL_VERSION]);
        match source.ip() {
            IpAddr::V4(ip) => {
                mac.update(&[4]);
                mac.update(&ip.octets());
            }
            IpAddr::V6(ip) => {
                mac.update(&[6]);
                mac.update(&ip.octets());
            }
        }
        mac.update(&source.port().to_be_bytes());
        mac.update(session_id);
        mac.update(&epoch.to_be_bytes());

        let digest = mac.finalize().into_bytes();
        digest[..16].try_into().expect("fixed HMAC prefix")
    }

    pub fn verify(
        &self,
        source: SocketAddr,
        session_id: &[u8; 16],
        cookie_epoch: u32,
        current_epoch: u32,
        cookie: &[u8; 16],
    ) -> bool {
        let Some(age) = current_epoch.checked_sub(cookie_epoch) else {
            return false;
        };
        if age > 1 {
            return false;
        }

        let expected = self.issue(source, session_id, cookie_epoch);
        bool::from(expected.ct_eq(cookie))
    }
}
