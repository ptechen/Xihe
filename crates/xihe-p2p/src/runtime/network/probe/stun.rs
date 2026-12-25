//! Compare observations from different destinations on one UDP socket.
//! Its ephemeral port is never used as a QUIC listener or a pairing route.
use super::*;
use bytecodec::{DecodeExt, EncodeExt};
use std::net::SocketAddr;
use stun_codec::{
    Message, MessageClass, MessageDecoder, MessageEncoder, TransactionId,
    rfc5389::{Attribute, attributes::XorMappedAddress, methods::BINDING},
};
use tokio::net::{UdpSocket, lookup_host};

const SERVERS: [(&str, u16); 2] = [("stun.cloudflare.com", 3478), ("stun.l.google.com", 19302)];

fn mapped(data: &[u8], id: TransactionId) -> Option<SocketAddr> {
    let msg = MessageDecoder::<Attribute>::new()
        .decode_from_bytes(data)
        .ok()?
        .ok()?;
    if msg.class() != MessageClass::SuccessResponse
        || msg.method() != BINDING
        || msg.transaction_id() != id
    {
        return None;
    }
    let addr = msg.get_attribute::<XorMappedAddress>()?.address();
    (addr.is_ipv4() && public(addr.ip()) && addr.port() != 0).then_some(addr)
}

async fn binding(socket: &UdpSocket, server: SocketAddr) -> Option<SocketAddr> {
    let id = TransactionId::new(Uuid::new_v4().as_bytes()[..12].try_into().ok()?);
    let bytes = MessageEncoder::new()
        .encode_into_bytes(Message::<Attribute>::new(
            MessageClass::Request,
            BINDING,
            id,
        ))
        .ok()?;
    let mut buf = [0u8; 1024];
    for _ in 0..2 {
        socket.send_to(&bytes, server).await.ok()?;
        let reply = timeout(Duration::from_millis(700), async {
            loop {
                let (size, from) = socket.recv_from(&mut buf).await.ok()?;
                if from == server
                    && let Some(addr) = mapped(&buf[..size], id)
                {
                    return Some(addr);
                }
            }
        })
        .await;
        if let Ok(addr) = reply {
            return addr;
        }
    }
    None
}

fn classify(local: SocketAddr, first: SocketAddr, second: Option<SocketAddr>) -> Nat {
    match second {
        Some(other) if other != first => Nat::Varies,
        _ if local == first => Nat::Direct,
        Some(_) => Nat::Stable,
        None => Nat::Translated,
    }
}

pub(super) async fn observe() -> Option<(Ipv4Addr, Nat)> {
    let mut destinations = Vec::new();
    for server in SERVERS {
        if let Ok(mut addrs) = lookup_host(server).await
            && let Some(addr) = addrs.find(|a| a.is_ipv4() && public(a.ip()))
            && destinations
                .iter()
                .all(|a: &SocketAddr| a.ip() != addr.ip())
        {
            destinations.push(addr);
        }
    }
    let route = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    route.connect(*destinations.first()?).await.ok()?;
    let ip = route.local_addr().ok()?.ip();
    let socket = UdpSocket::bind(SocketAddr::new(ip, 0)).await.ok()?;
    let mut replies = Vec::new();
    for server in destinations {
        if let Some(observed) = binding(&socket, server).await {
            replies.push(observed);
        }
    }
    let first = *replies.first()?;
    let IpAddr::V4(external) = first.ip() else {
        return None;
    };
    Some((
        external,
        classify(socket.local_addr().ok()?, first, replies.get(1).copied()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_is_distinct_from_inbound_reachability() {
        let local = "192.168.0.106:4050".parse().unwrap();
        let observed = "8.8.8.8:5129".parse().unwrap();
        assert_eq!(classify(local, observed, None), Nat::Translated);
        assert_eq!(classify(local, observed, Some(observed)), Nat::Stable);
        assert_eq!(
            classify(local, observed, Some("8.8.8.8:5130".parse().unwrap())),
            Nat::Varies
        );
        assert_eq!(classify(observed, observed, Some(observed)), Nat::Direct);
    }

    #[test]
    fn only_matching_binding_success_with_public_ip_counts() {
        let id = TransactionId::new([9; 12]);
        for ip in ["8.8.8.8:4000", "100.64.0.2:4000", "127.0.0.1:4000"] {
            let addr: SocketAddr = ip.parse().unwrap();
            let mut msg = Message::<Attribute>::new(MessageClass::SuccessResponse, BINDING, id);
            msg.add_attribute(XorMappedAddress::new(addr));
            let bytes = MessageEncoder::new().encode_into_bytes(msg).unwrap();
            assert_eq!(mapped(&bytes, id), public(addr.ip()).then_some(addr));
            assert!(mapped(&bytes, TransactionId::new([7; 12])).is_none());
            assert!(mapped(&bytes[..17], id).is_none());
        }
    }
}
