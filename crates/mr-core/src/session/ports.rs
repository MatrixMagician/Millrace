//! Ports that the router forwards besides those of the engine. Ported from `PortForwarderImpl` and the
//! functions of `SessionImpl` that it calls.

use std::collections::{BTreeMap, BTreeSet};

use mr_engine::PortProtocol;

use super::Session;
use crate::LogKind;
use crate::settings::port_forwarding;

/// What each service wants, and what the engine has asked the router for.
#[derive(Default)]
pub(super) struct Ports {
    wanted: BTreeMap<&'static str, u16>,
    mapped: BTreeMap<u16, Vec<i32>>,
}

impl Session {
    /// Asks the router for the port of a service while forwarding is on. `None` gives the port back.
    /// Services that share a port share its mapping.
    pub fn forward_port(&mut self, service: &'static str, port: Option<u16>) {
        match port {
            Some(port) => self.ports.wanted.insert(service, port),
            None => self.ports.wanted.remove(service),
        };
        self.map_ports();
    }

    /// Follows the settings of the embedded tracker, and tries again to listen if that has failed.
    /// `apply_settings` leaves this out, because upstream only does it when a client sets the switch.
    /// Ported from `SessionImpl::enableTracker`.
    pub fn apply_embedded_tracker(&mut self) {
        let port = self.settings.embedded_tracker_port();
        self.forward_port("embeddedTracker", port.filter(|_| self.settings.forwards_tracker_port()));
        self.tracker_request = Some(port);
    }

    /// Where the tracker has to listen from now on, if it was asked to change.
    pub(crate) fn take_tracker_request(&mut self) -> Option<Option<u16>> {
        self.tracker_request.take()
    }

    pub(super) fn apply_port_forwarding(&mut self, enabled: bool) {
        if enabled == self.applied.forwards_ports {
            return;
        }
        self.applied.forwards_ports = enabled;
        self.report(self.engine.apply_settings(&port_forwarding(enabled)));
        self.log_port_forwarding();
        // The engine drops its mappings when it turns forwarding off.
        self.ports.mapped.clear();
        self.map_ports();
    }

    pub(super) fn log_port_forwarding(&self) {
        let state = if self.applied.forwards_ports { "ON" } else { "OFF" };
        self.log.add(LogKind::Info, format!("UPnP/NAT-PMP support: {state}"));
    }

    fn map_ports(&mut self) {
        if !self.applied.forwards_ports {
            return;
        }
        let wanted: BTreeSet<u16> = self.ports.wanted.values().copied().collect();
        for (_, mappings) in self.ports.mapped.extract_if(.., |port, _| !wanted.contains(port)).collect::<Vec<_>>() {
            for mapping in mappings {
                self.report(self.engine.delete_port_mapping(mapping));
            }
        }
        for port in wanted {
            if self.ports.mapped.contains_key(&port) {
                continue;
            }
            match self.engine.add_port_mapping(PortProtocol::Tcp, port) {
                Ok(mappings) => drop(self.ports.mapped.insert(port, mappings)),
                Err(error) => self.log.add(LogKind::Warning, error.to_string()),
            }
        }
    }
}
