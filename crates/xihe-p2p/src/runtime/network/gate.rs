//! Admit encrypted connections for a short pairing window, never grant workspace
//! access here. An opted-in relay must also accept callers of reserved endpoints.
use super::*;
use libp2p::{
    core::{Endpoint, transport::PortUse},
    swarm::{ConnectionDenied, ConnectionId, FromSwarm, ToSwarm, dummy},
};
use std::{
    convert::Infallible,
    task::{Context, Poll},
};

#[derive(Default)]
pub(super) struct Gate {
    pub known: HashSet<PeerId>,
    pub accepting: bool,
}

impl Gate {
    pub fn allow_peer(&mut self, peer: PeerId) {
        self.known.insert(peer);
    }

    fn check(
        &self,
        peer: PeerId,
    ) -> std::result::Result<dummy::ConnectionHandler, ConnectionDenied> {
        if self.known.contains(&peer) {
            Ok(dummy::ConnectionHandler)
        } else {
            Err(ConnectionDenied::new("device is not paired"))
        }
    }
}

impl NetworkBehaviour for Gate {
    type ConnectionHandler = dummy::ConnectionHandler;
    type ToSwarm = Infallible;

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> std::result::Result<Self::ConnectionHandler, ConnectionDenied> {
        if self.accepting {
            return Ok(dummy::ConnectionHandler);
        }
        self.check(peer)
    }

    fn handle_pending_outbound_connection(
        &mut self,
        _: ConnectionId,
        peer: Option<PeerId>,
        _: &[Multiaddr],
        _: Endpoint,
    ) -> std::result::Result<Vec<Multiaddr>, ConnectionDenied> {
        if let Some(peer) = peer {
            self.check(peer)?;
        }
        Ok(Vec::new())
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> std::result::Result<Self::ConnectionHandler, ConnectionDenied> {
        self.check(peer)
    }

    fn on_swarm_event(&mut self, _: FromSwarm) {}
    fn on_connection_handler_event(&mut self, _: PeerId, _: ConnectionId, event: Infallible) {
        match event {}
    }
    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Infallible, Infallible>> {
        Poll::Pending
    }
}
