//! A Wi-Fi station exposes Ethernet frames after association and WPA2 complete.
//! Polling advances connection state, so UART and network management keep running
//! while the access point is absent. Credentials never appear in status events.
use super::{
    random,
    rtl8188cu::{CcmpKey, Error, Rtl8188cu},
    usb::{dwc2::Dwc2, UsbDevice},
};
use gabix_kernel::{
    device::{EthernetFrame, FrameDevice, MAX_ETHERNET_FRAME_LEN},
    net::{
        wifi::{self, CcmpLink},
        wpa2,
    },
};

// Connection policy, measured against the Pi's microsecond system timer.
// Scan channels 1..=13; each authentication/association request gets three tries.
const FIRST_SCAN_CHANNEL: u8 = 1;
const LAST_SCAN_CHANNEL: u8 = 13;
const SCAN_DWELL_US: u32 = 300_000;
const JOIN_RETRY_US: u32 = 1_000_000;
const JOIN_ATTEMPTS: u8 = 3;
const SECURITY_TIMEOUT_US: u32 = 10_000_000;
const LINK_SILENCE_TIMEOUT_US: u32 = 15_000_000;
const RECONNECT_BACKOFF_US: u32 = 2_000_000;
// Zero in our event log identifies a local timeout/error without an AP reason.
const LOCAL_DISCONNECT_REASON: u16 = 0;
const EAPOL_ETHERTYPE: [u8; 2] = [0x88, 0x8e];
// EAPOL header (4 bytes) + descriptor type (1 byte), then key-information flags.
const EAPOL_KEY_INFORMATION: core::ops::Range<usize> = 5..7;
const PAIRWISE_MESSAGE_1_FLAGS: [u8; 2] = [0, 0x8a];
const SYSTEM_TIMER_LOW: *const u32 = 0x3f00_3004 as *const u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Listen for a beacon advertising the configured network.
    Scanning,
    /// Open-system station authentication, before password verification.
    Authenticating,
    /// Ask the access point to accept our station and security capabilities.
    Associating,
    /// Exchange WPA2 messages and install the negotiated packet keys.
    Securing,
    /// Encrypted frames are available to the existing DHCP/IP stack.
    Online,
    /// Pause before discarding old keys and starting the scan again.
    Backoff,
}
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // Diagnostic payloads are read by the derived Debug implementation.
pub(crate) enum Event {
    State(State),
    Disconnected(u16),
    Hardware(Error),
    Rejected(wpa2::Error),
    GroupKeyUpdated,
}
#[derive(Clone, Copy)]
struct AccessPoint {
    address: [u8; 6],
    capabilities: u16,
}

#[allow(clippy::large_enum_variant)] // Single boxed station instance; avoid allocating in the poll loop.
enum Phase {
    Scanning {
        channel: u8,
        entered: u32,
    },
    Authenticating {
        ap: AccessPoint,
        attempts: u8,
        entered: u32,
    },
    Associating {
        ap: AccessPoint,
        attempts: u8,
        entered: u32,
    },
    Securing {
        ap: AccessPoint,
        supplicant: wpa2::Supplicant,
        entered: u32,
    },
    Online {
        ap: AccessPoint,
        supplicant: wpa2::Supplicant,
        link: CcmpLink,
        // Refreshed by a matching beacon or an accepted encrypted data frame.
        last_beacon: u32,
    },
    Backoff {
        entered: u32,
    },
}

pub(crate) struct WifiEthernet {
    radio: Rtl8188cu,
    ssid: &'static [u8],
    pmk: &'static [u8; 32],
    phase: Phase,
    sequence: u16,
    event: Option<Event>,
}
impl FrameDevice for WifiEthernet {
    fn mac_address(&self) -> [u8; 6] {
        self.radio.mac_address()
    }
    fn transmit(&mut self, ethernet: &[u8]) -> bool {
        let Phase::Online { link, .. } = &mut self.phase else {
            return false;
        };
        match transmit_encrypted(&mut self.radio, link, ethernet) {
            Ok(()) => true,
            Err(error) => {
                self.hardware_failure(error);
                false
            }
        }
    }
    fn receive(&mut self) -> Option<EthernetFrame> {
        match self.poll_frame() {
            Ok(frame) => frame,
            Err(error) => {
                self.hardware_failure(error);
                None
            }
        }
    }
}
impl WifiEthernet {
    pub(super) unsafe fn configure(
        host: Dwc2,
        device: UsbDevice,
        ssid: &'static [u8],
        pmk: &'static [u8; 32],
        firmware: &[u8],
    ) -> Result<Self, Error> {
        if ssid.is_empty() || ssid.len() > wifi::MAX_NETWORK_NAME_BYTES {
            return Err(Error::Configuration);
        }
        let radio = Rtl8188cu::open(host, device, firmware)?;
        let now = clock();
        Ok(Self {
            radio,
            ssid,
            pmk,
            phase: Phase::Scanning {
                channel: FIRST_SCAN_CHANNEL,
                entered: now,
            },
            sequence: 1,
            event: Some(Event::State(State::Scanning)),
        })
    }
    pub(super) fn link_up(&self) -> bool {
        matches!(self.phase, Phase::Online { .. })
    }
    pub(super) fn take_event(&mut self) -> Option<Event> {
        self.event.take()
    }

    fn poll_frame(&mut self) -> Result<Option<EthernetFrame>, Error> {
        self.advance_deadline()?;
        #[repr(align(64))]
        struct Buffer([u8; 4096]);
        let mut buffer = Buffer([0; 4096]);
        let Some(received) = self.radio.receive_frame(&mut buffer.0) else {
            return Ok(None);
        };
        let frame = received.bytes;
        if let Some(beacon) = wifi::parse_beacon(frame) {
            match &mut self.phase {
                Phase::Scanning { channel, .. }
                    if beacon.ssid == self.ssid && beacon.rsn == Some(&wpa2::RSN[2..]) =>
                {
                    let channel = beacon.channel.unwrap_or(*channel);
                    if !(FIRST_SCAN_CHANNEL..=LAST_SCAN_CHANNEL).contains(&channel) {
                        return Ok(None);
                    }
                    self.radio.prepare_station(beacon.bssid, channel)?;
                    self.radio.clear_keys()?;
                    let ap = AccessPoint {
                        address: beacon.bssid,
                        capabilities: beacon.capabilities,
                    };
                    self.transition(Phase::Authenticating {
                        ap,
                        attempts: 0,
                        entered: clock(),
                    });
                    self.send_join()?;
                }
                Phase::Online {
                    ap, last_beacon, ..
                } if ap.address == beacon.bssid => {
                    *last_beacon = clock();
                }
                _ => {}
            }
            return Ok(None);
        }
        let Some(ap) = self.phase.access_point() else {
            return Ok(None);
        };
        if frame.len() >= wifi::MANAGEMENT_HEADER_BYTES + 2
            && matches!(frame[0], wifi::DISASSOCIATION | wifi::DEAUTHENTICATION)
            && frame[1] & wifi::DISTRIBUTION_DIRECTION_MASK == 0
            && frame[wifi::ADDRESS_1] == self.radio.mac_address()
            && frame[wifi::ADDRESS_2] == ap.address
            && frame[wifi::ADDRESS_3] == ap.address
        {
            self.disconnect(u16::from_le_bytes([frame[24], frame[25]]));
            return Ok(None);
        }
        if matches!(
            self.phase,
            Phase::Authenticating { .. } | Phase::Associating { .. }
        ) {
            let authenticating = matches!(self.phase, Phase::Authenticating { .. });
            let subtype = if authenticating {
                wifi::AUTHENTICATION
            } else {
                wifi::ASSOCIATION_RESPONSE
            };
            if let Some(status) =
                wifi::management_reply_status(frame, subtype, self.radio.mac_address(), ap.address)
            {
                if status != wifi::STATUS_SUCCESS {
                    self.disconnect(status);
                } else if authenticating {
                    self.transition(Phase::Associating {
                        ap,
                        attempts: 0,
                        entered: clock(),
                    });
                    self.send_join()?;
                } else {
                    self.radio.configure_station_rates()?;
                    let nonce = random::nonce().ok_or(Error::Configuration)?;
                    let supplicant = wpa2::Supplicant::new(
                        *self.pmk,
                        self.radio.mac_address(),
                        ap.address,
                        nonce,
                    );
                    self.transition(Phase::Securing {
                        ap,
                        supplicant,
                        entered: clock(),
                    });
                }
            }
            return Ok(None);
        }
        if let Some(packet) = wifi::eapol_reply(frame, self.radio.mac_address(), ap.address) {
            self.handle_eapol(packet, false)?;
            return Ok(None);
        }
        if !received.hardware_decrypted {
            return Ok(None);
        }
        let Phase::Online {
            ap,
            link,
            last_beacon,
            ..
        } = &mut self.phase
        else {
            return Ok(None);
        };
        let ap_address = ap.address;
        let mut ethernet = [0u8; MAX_ETHERNET_FRAME_LEN];
        let Some(length) = link.receive(frame, &mut ethernet) else {
            return Ok(None);
        };
        *last_beacon = clock();
        if ethernet[12..14] == EAPOL_ETHERTYPE {
            if ethernet[..6] == self.radio.mac_address() && ethernet[6..12] == ap_address {
                self.handle_eapol(&ethernet[14..length], true)?;
            }
            return Ok(None);
        }
        Ok(Some(EthernetFrame::from_bytes(&ethernet[..length])))
    }
    fn handle_eapol(&mut self, packet: &[u8], encrypted: bool) -> Result<(), Error> {
        // Full pairwise reauthentication starts with a new station nonce.
        if matches!(self.phase, Phase::Online { .. })
            && packet.get(EAPOL_KEY_INFORMATION) == Some(&PAIRWISE_MESSAGE_1_FLAGS)
        {
            self.reconnect();
            return Ok(());
        }
        let mut reply = [0u8; 1024];
        match &mut self.phase {
            Phase::Securing { ap, supplicant, .. } => {
                let ap_address = ap.address;
                let response = match supplicant.receive(packet, &mut reply) {
                    Ok(response) => response,
                    Err(error) => {
                        self.event = Some(Event::Rejected(error));
                        return Ok(());
                    }
                };
                let mut new_link = None;
                if let Some(keys) = response.install {
                    let pairwise = keys.pairwise.ok_or(Error::Configuration)?;
                    self.radio.install_key(CcmpKey::Pairwise {
                        peer: ap_address,
                        key: &pairwise,
                    })?;
                    new_link = Some(
                        CcmpLink::new(
                            self.radio.mac_address(),
                            ap_address,
                            keys.group_id,
                            keys.group_receive_counter,
                        )
                        .ok_or(Error::Configuration)?,
                    );
                    self.radio.install_key(CcmpKey::Group {
                        id: keys.group_id,
                        key: &keys.group,
                    })?;
                }
                let established = supplicant.established();
                transmit_eapol(
                    &mut self.radio,
                    &mut self.sequence,
                    ap_address,
                    &reply[..response.length],
                )?;
                if established {
                    let link = new_link.ok_or(Error::Configuration)?;
                    if let Phase::Securing { ap, supplicant, .. } =
                        core::mem::replace(&mut self.phase, Phase::Backoff { entered: 0 })
                    {
                        self.transition(Phase::Online {
                            ap,
                            supplicant,
                            link,
                            last_beacon: clock(),
                        });
                    }
                }
            }
            Phase::Online {
                ap,
                supplicant,
                link,
                ..
            } => {
                let ap_address = ap.address;
                let response = match supplicant.receive(packet, &mut reply) {
                    Ok(response) => response,
                    Err(error) => {
                        self.event = Some(Event::Rejected(error));
                        return Ok(());
                    }
                };
                if let Some(keys) = response.install {
                    if let Some(pairwise) = keys.pairwise {
                        self.radio.install_key(CcmpKey::Pairwise {
                            peer: ap_address,
                            key: &pairwise,
                        })?;
                        *link = CcmpLink::new(
                            self.radio.mac_address(),
                            ap_address,
                            keys.group_id,
                            keys.group_receive_counter,
                        )
                        .ok_or(Error::Configuration)?;
                    } else {
                        link.install_group(keys.group_id, keys.group_receive_counter)
                            .ok_or(Error::Configuration)?;
                        self.event = Some(Event::GroupKeyUpdated);
                    }
                    self.radio.install_key(CcmpKey::Group {
                        id: keys.group_id,
                        key: &keys.group,
                    })?;
                }
                if encrypted {
                    let mut ethernet = [0u8; 1100];
                    ethernet[..6].copy_from_slice(&ap_address);
                    ethernet[6..12].copy_from_slice(&self.radio.mac_address());
                    ethernet[12..14].copy_from_slice(&EAPOL_ETHERTYPE);
                    ethernet[14..14 + response.length].copy_from_slice(&reply[..response.length]);
                    transmit_encrypted(&mut self.radio, link, &ethernet[..14 + response.length])?;
                } else {
                    transmit_eapol(
                        &mut self.radio,
                        &mut self.sequence,
                        ap_address,
                        &reply[..response.length],
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// Disconnect this station and start a fresh handshake with a fresh nonce.
    /// Used for local recovery as well as the physical reconnect check.
    pub(super) fn reconnect(&mut self) {
        if let Some(ap) = self.phase.access_point() {
            let mut frame = [0u8; wifi::MANAGEMENT_HEADER_BYTES + 2];
            frame[0] = wifi::DEAUTHENTICATION;
            frame[wifi::ADDRESS_1].copy_from_slice(&ap.address);
            frame[wifi::ADDRESS_2].copy_from_slice(&self.radio.mac_address());
            frame[wifi::ADDRESS_3].copy_from_slice(&ap.address);
            frame[24..26].copy_from_slice(&wifi::REASON_STATION_LEAVING.to_le_bytes());
            let _ = self.radio.transmit(&frame);
        }
        self.disconnect(wifi::REASON_STATION_LEAVING);
    }
    fn hardware_failure(&mut self, error: Error) {
        self.disconnect(LOCAL_DISCONNECT_REASON);
        self.event = Some(Event::Hardware(error));
    }
    fn advance_deadline(&mut self) -> Result<(), Error> {
        let now = clock();
        match &mut self.phase {
            Phase::Scanning { channel, entered }
                if now.wrapping_sub(*entered) >= SCAN_DWELL_US =>
            {
                *channel = *channel % LAST_SCAN_CHANNEL + FIRST_SCAN_CHANNEL;
                self.radio.set_channel(*channel)?;
                *entered = now;
            }
            Phase::Authenticating {
                attempts, entered, ..
            }
            | Phase::Associating {
                attempts, entered, ..
            } if now.wrapping_sub(*entered) >= JOIN_RETRY_US => {
                if *attempts >= JOIN_ATTEMPTS {
                    self.disconnect(LOCAL_DISCONNECT_REASON);
                } else {
                    self.send_join()?;
                }
            }
            Phase::Securing { entered, .. }
                if now.wrapping_sub(*entered) >= SECURITY_TIMEOUT_US =>
            {
                self.disconnect(LOCAL_DISCONNECT_REASON);
            }
            Phase::Online { last_beacon, .. }
                if now.wrapping_sub(*last_beacon) >= LINK_SILENCE_TIMEOUT_US =>
            {
                self.disconnect(LOCAL_DISCONNECT_REASON);
            }
            Phase::Backoff { entered }
                if now.wrapping_sub(*entered) >= RECONNECT_BACKOFF_US =>
            {
                self.radio.clear_keys()?;
                self.radio.set_channel(FIRST_SCAN_CHANNEL)?;
                self.transition(Phase::Scanning {
                    channel: FIRST_SCAN_CHANNEL,
                    entered: clock(),
                });
            }
            _ => {}
        }
        Ok(())
    }
    fn disconnect(&mut self, reason: u16) {
        self.transition(Phase::Backoff { entered: clock() });
        self.event = Some(Event::Disconnected(reason));
    }
    fn transition(&mut self, phase: Phase) {
        self.event = Some(Event::State(phase.state()));
        self.phase = phase;
    }
    fn send_join(&mut self) -> Result<(), Error> {
        let mut frame = [0u8; 256];
        let (length, attempts, entered) = match &mut self.phase {
            Phase::Authenticating {
                ap,
                attempts,
                entered,
            } => (
                wifi::authentication_request(
                    &mut frame,
                    self.radio.mac_address(),
                    ap.address,
                    self.sequence,
                ),
                attempts,
                entered,
            ),
            Phase::Associating {
                ap,
                attempts,
                entered,
            } => (
                wifi::association_request(
                    &mut frame,
                    self.radio.mac_address(),
                    ap.address,
                    self.sequence,
                    self.ssid,
                    ap.capabilities,
                ),
                attempts,
                entered,
            ),
            _ => return Err(Error::Configuration),
        };
        let length = length.ok_or(Error::Configuration)?;
        self.sequence = self.sequence.wrapping_add(1);
        self.radio.transmit(&frame[..length])?;
        *attempts += 1;
        *entered = clock();
        Ok(())
    }
}
impl Phase {
    fn state(&self) -> State {
        match self {
            Self::Scanning { .. } => State::Scanning,
            Self::Authenticating { .. } => State::Authenticating,
            Self::Associating { .. } => State::Associating,
            Self::Securing { .. } => State::Securing,
            Self::Online { .. } => State::Online,
            Self::Backoff { .. } => State::Backoff,
        }
    }
    fn access_point(&self) -> Option<AccessPoint> {
        match self {
            Self::Authenticating { ap, .. }
            | Self::Associating { ap, .. }
            | Self::Securing { ap, .. }
            | Self::Online { ap, .. } => Some(*ap),
            Self::Scanning { .. } | Self::Backoff { .. } => None,
        }
    }
}
fn transmit_eapol(
    radio: &mut Rtl8188cu,
    sequence: &mut u16,
    ap: [u8; 6],
    payload: &[u8],
) -> Result<(), Error> {
    let mut frame = [0u8; 1100];
    let length = wifi::eapol_request(&mut frame, radio.mac_address(), ap, *sequence, payload)
        .ok_or(Error::Configuration)?;
    *sequence = sequence.wrapping_add(1);
    radio.transmit(&frame[..length])
}
fn transmit_encrypted(
    radio: &mut Rtl8188cu,
    link: &mut CcmpLink,
    ethernet: &[u8],
) -> Result<(), Error> {
    let mut frame = [0u8; 2048];
    let length = link
        .transmit(ethernet, &mut frame)
        .ok_or(Error::Configuration)?;
    radio.transmit(&frame[..length])
}
fn clock() -> u32 {
    unsafe { core::ptr::read_volatile(SYSTEM_TIMER_LOW) }
}
