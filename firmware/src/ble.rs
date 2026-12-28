//! NimBLE HOGP peripheral session: NVS, security, advertising, connection tracking,
//! and the `ble_gatts_notify_custom` touch report path.

use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use log::{info, warn};

use esp_idf_svc::ble::gap::{BleAdvParams, GapEvent};
use esp_idf_svc::ble::gatt::server::{BleGattRegister, GattsEvent};
use esp_idf_svc::ble::{
    ensure_addr, BleDriver, BleError, BleSecurity, BleUuid, ConnHandle, HostEvent,
};
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::{
    ble_gap_adv_rsp_set_data, ble_gatts_notify_custom, ble_hs_mbuf_from_flat,
    BLE_GAP_REPEAT_PAIRING_IGNORE, BLE_HS_IO_NO_INPUT_OUTPUT, BLE_SM_PAIR_KEY_DIST_ENC,
    BLE_SM_PAIR_KEY_DIST_ID,
};

use crate::gatt;
use crate::hid::{TouchEncoder, TOUCH_REPORT_LEN};

/// Generic GAP device name; HOGP/Android pairing displays this name.
const DEVICE_NAME: &str = "TouchRig";

/// Must match `CONFIG_BT_NIMBLE_MAX_CONNECTIONS` in sdkconfig.defaults.
const MAX_CONNECTIONS: usize = 3;

// Legacy connectable advertising payload (31-byte limit):
//   Flags (3 bytes) + HOGP 16-bit UUID list (4 bytes) + control 128-bit UUID list (18 bytes).
const fn build_adv_data(control_uuid_le: [u8; 16]) -> [u8; 25] {
    let mut data = [0u8; 25];
    data[0] = 0x02; // AD length: 2
    data[1] = 0x01; // AD type: Flags
    data[2] = 0x06; // LE General Discoverable Mode | BR/EDR Not Supported

    data[3] = 0x03; // AD length: 3
    data[4] = 0x03; // AD type: Complete List of 16-bit Service Class UUIDs
    let hid_uuid = gatt::HID_SERVICE_UUID;
    data[5] = (hid_uuid & 0xFF) as u8;
    data[6] = (hid_uuid >> 8) as u8;

    data[7] = 0x11; // AD length: 17
    data[8] = 0x07; // AD type: Complete List of 128-bit Service Class UUIDs
    let mut i = 0;
    while i < 16 {
        data[9 + i] = control_uuid_le[i];
        i += 1;
    }
    data
}

const ADV_DATA: [u8; 25] = build_adv_data(gatt::CONTROL_SERVICE_UUID_LE);

// Scan response carries the complete local name ("TouchRig"): AD length 9, type 0x09.
const SCAN_RSP_DATA: [u8; 10] = [
    0x09, 0x09, b'T', b'o', b'u', b'c', b'h', b'R', b'i', b'g',
];

const _: () = assert!(DEVICE_NAME.len() == 8);

#[derive(Clone, Copy, Debug)]
struct PeerState {
    conn_handle: ConnHandle,
    encrypted: bool,
    hid_subscribed: bool,
}

impl PeerState {
    const fn new(conn_handle: ConnHandle) -> Self {
        Self {
            conn_handle,
            encrypted: false,
            hid_subscribed: false,
        }
    }
}

struct HostState {
    peers: Vec<PeerState>,
    input_report_val_handle: u16,
    feature_report_val_handle: u16,
    report_char_registrations: u8,
    report_ref_registrations: u8,
}

impl HostState {
    const fn new() -> Self {
        Self {
            peers: Vec::new(),
            input_report_val_handle: 0,
            feature_report_val_handle: 0,
            report_char_registrations: 0,
            report_ref_registrations: 0,
        }
    }

    fn reset(&mut self) {
        self.peers.clear();
        self.input_report_val_handle = 0;
        self.feature_report_val_handle = 0;
        self.report_char_registrations = 0;
        self.report_ref_registrations = 0;
    }

    fn peer_mut(&mut self, conn_handle: ConnHandle) -> &mut PeerState {
        if let Some(index) = self
            .peers
            .iter()
            .position(|peer| peer.conn_handle == conn_handle)
        {
            &mut self.peers[index]
        } else {
            self.peers.push(PeerState::new(conn_handle));
            self.peers.last_mut().expect("just pushed peer")
        }
    }
}

static STATE: Mutex<HostState> = Mutex::new(HostState::new());
static HOST_SYNCED: AtomicBool = AtomicBool::new(false);
static NEEDS_ADV: AtomicBool = AtomicBool::new(false);
static ADV_CONFIGURED: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, HostState> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn uuid16_of(uuid: &BleUuid) -> Option<u16> {
    match uuid {
        BleUuid::Uuid16(uuid) => Some(uuid.value),
        BleUuid::Uuid128(_) => None,
    }
}

fn on_gatts_event(event: GattsEvent<'_>) -> u8 {
    match event {
        GattsEvent::Register(register) => {
            match register {
                BleGattRegister::Service { uuid, handle } => {
                    if let Some(uuid) = uuid16_of(&uuid) {
                        info!("GATT service registered: uuid=0x{uuid:04x} handle={handle}");
                    }
                }
                BleGattRegister::Characteristic {
                    uuid,
                    def_handle,
                    val_handle,
                } => {
                    if uuid16_of(&uuid) == Some(gatt::HID_REPORT_UUID) {
                        // Table order: Input Report (ID 1) first, Feature Report second.
                        let mut state = state();
                        let index = state.report_char_registrations;
                        state.report_char_registrations =
                            state.report_char_registrations.saturating_add(1);
                        if index == 0 {
                            state.input_report_val_handle = val_handle;
                            drop(state);
                            info!(
                                "HID input report registered: def_handle={def_handle} val_handle={val_handle}"
                            );
                        } else {
                            state.feature_report_val_handle = val_handle;
                            drop(state);
                            info!(
                                "HID feature report registered: def_handle={def_handle} val_handle={val_handle}"
                            );
                        }
                    } else if let Some(uuid) = uuid16_of(&uuid) {
                        info!(
                            "GATT char registered: uuid=0x{uuid:04x} def_handle={def_handle} val_handle={val_handle}"
                        );
                    }
                }
                BleGattRegister::Descriptor { uuid, handle } => {
                    if uuid16_of(&uuid) == Some(gatt::REPORT_REFERENCE_UUID) {
                        let mut state = state();
                        let index = state.report_ref_registrations;
                        state.report_ref_registrations =
                            state.report_ref_registrations.saturating_add(1);
                        drop(state);
                        info!(
                            "Report Reference descriptor registered: #{} handle={handle}",
                            index + 1
                        );
                    }
                }
                BleGattRegister::Other => {}
            }
            0
        }
        GattsEvent::SubscriptionChanged {
            conn_handle,
            attr_handle,
            reason,
            cur_notify,
            ..
        } => {
            let mut state = state();
            let input_handle = state.input_report_val_handle;
            if input_handle != 0 && attr_handle == input_handle {
                let peer = state.peer_mut(conn_handle);
                peer.hid_subscribed = cur_notify;
                let encrypted = peer.encrypted;
                drop(state);
                info!(
                    "HID input report subscription: conn={conn_handle} notify={cur_notify} encrypted={encrypted} reason={reason:?}"
                );
            }
            0
        }
        GattsEvent::NotifyComplete {
            conn_handle,
            attr_handle,
            status,
            ..
        } => {
            if status != 0 {
                warn!(
                    "HID notification failed: conn={conn_handle} attr_handle={attr_handle} status={status}"
                );
            }
            0
        }
        // Raw characteristics use `gatt_access`; these events should not arrive for them.
        GattsEvent::Read { .. } | GattsEvent::Write { .. } => 0,
    }
}

fn on_host_event(event: HostEvent) {
    match event {
        HostEvent::Sync => {
            HOST_SYNCED.store(true, Ordering::SeqCst);
            NEEDS_ADV.store(true, Ordering::SeqCst);
            info!("NimBLE host synced");
        }
        HostEvent::Reset { reason } => {
            HOST_SYNCED.store(false, Ordering::SeqCst);
            ADV_CONFIGURED.store(false, Ordering::SeqCst);
            NEEDS_ADV.store(false, Ordering::SeqCst);
            state().reset();
            warn!("NimBLE host reset: reason={reason}");
        }
    }
}

fn on_gap_event(event: GapEvent) -> i32 {
    match event {
        GapEvent::Connect {
            conn_handle,
            status,
        } => match status {
            Ok(()) => {
                let active = {
                    let mut state = state();
                    state.peer_mut(conn_handle);
                    state.peers.len()
                };
                info!("BLE connected: handle={conn_handle} active={active}/{MAX_CONNECTIONS}");
                // Restart connectable advertising while another connection slot remains.
                if active < MAX_CONNECTIONS {
                    NEEDS_ADV.store(true, Ordering::SeqCst);
                }
            }
            Err(err) => {
                warn!("BLE connect failed: handle={conn_handle} err={err:?}");
                NEEDS_ADV.store(true, Ordering::SeqCst);
            }
        },
        GapEvent::Disconnect {
            conn_handle,
            reason,
        } => {
            let active = {
                let mut state = state();
                if let Some(index) = state
                    .peers
                    .iter()
                    .position(|peer| peer.conn_handle == conn_handle)
                {
                    state.peers.remove(index);
                }
                state.peers.len()
            };
            info!(
                "BLE disconnected: handle={conn_handle} reason={reason:?} active={active}/{MAX_CONNECTIONS}"
            );
            NEEDS_ADV.store(true, Ordering::SeqCst);
        }
        GapEvent::EncChange {
            conn_handle,
            status,
        } => {
            let encrypted = status.is_ok();
            {
                let mut state = state();
                state.peer_mut(conn_handle).encrypted = encrypted;
            }
            match status {
                Ok(()) => info!("BLE link encrypted: handle={conn_handle}"),
                Err(err) => warn!(
                    "BLE encryption change failed: handle={conn_handle} err={err:?}"
                ),
            }
        }
        GapEvent::Mtu {
            conn_handle,
            value,
        } => info!("BLE MTU updated: handle={conn_handle} mtu={value}"),
        GapEvent::RepeatPairing { conn_handle } => {
            warn!("BLE repeat pairing requested: handle={conn_handle}");
            return BLE_GAP_REPEAT_PAIRING_IGNORE as i32;
        }
        GapEvent::Other => {}
    }

    0
}

fn start_advertising<S>(driver: &BleDriver<'_, S>) -> Result<(), BleError> {
    ensure_addr(false)?;

    if !ADV_CONFIGURED.load(Ordering::SeqCst) {
        driver.set_device_name(DEVICE_NAME)?;
        driver.adv_set_data(&ADV_DATA)?;
        let rc = unsafe {
            ble_gap_adv_rsp_set_data(SCAN_RSP_DATA.as_ptr(), SCAN_RSP_DATA.len() as c_int)
        };
        BleError::from_raw(rc)?;
        ADV_CONFIGURED.store(true, Ordering::SeqCst);
    }

    let params = BleAdvParams {
        conn_mode: 2,   // BLE_GAP_CONN_MODE_UND (connectable undirected)
        disc_mode: 2,   // BLE_GAP_DISC_MODE_GEN (general discoverable)
        itvl_min: 0x30, // 30 ms (0.625 ms units)
        itvl_max: 0x60, // 60 ms
        ..Default::default()
    };

    driver.adv_start(0 /* BLE_OWN_ADDR_PUBLIC */, &params)
}

pub fn run() -> Result<()> {
    // Initialize NVS before NimBLE so SMP bonding records can persist
    // (CONFIG_BT_NIMBLE_NVS_PERSIST=y). Keep the guard alive for the program lifetime.
    let _nvs = EspDefaultNvsPartition::take()?;
    let peripherals = Peripherals::take()?;

    let mut driver = BleDriver::new_with_services(peripherals.modem, &gatt::SERVICES)?;

    // Just Works: LE Secure Connections, bonding, no MITM, security level 2.
    let security = BleSecurity {
        io_cap: BLE_HS_IO_NO_INPUT_OUTPUT as u8,
        oob_data_flag: false,
        bonding: true,
        mitm: false,
        secure_connections: true,
        secure_connections_only: false,
        keypress: false,
        min_sec_level: 2,
        our_key_dist: (BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID) as u8,
        their_key_dist: (BLE_SM_PAIR_KEY_DIST_ENC | BLE_SM_PAIR_KEY_DIST_ID) as u8,
    };
    driver.set_security(&security)?;

    driver.gatts_subscribe(on_gatts_event);
    driver.host_subscribe(on_host_event);
    driver.gap_subscribe(on_gap_event);

    driver.start()?;
    info!("HOGP touch firmware started (device name {DEVICE_NAME:?})");

    loop {
        FreeRtos::delay_ms(20);

        if !NEEDS_ADV.swap(false, Ordering::SeqCst) {
            continue;
        }
        if !HOST_SYNCED.load(Ordering::SeqCst) {
            continue;
        }

        let active = state().peers.len();
        if active >= MAX_CONNECTIONS {
            info!("BLE connection slots full ({active}/{MAX_CONNECTIONS}); advertising paused");
            continue;
        }

        match start_advertising(&driver) {
            Ok(()) => info!("BLE advertising started (active={active}/{MAX_CONNECTIONS})"),
            Err(err) => {
                warn!("BLE advertising start failed: {err:?}; retrying");
                NEEDS_ADV.store(true, Ordering::SeqCst);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// HOGP touch report notification path
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Down { x: u16, y: u16 },
    Move { x: u16, y: u16 },
    Up,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchError {
    /// No connected, encrypted, subscribed HID peer / input report handle registered yet.
    NotReady,
    /// NimBLE could not allocate an mbuf for the notification.
    NoMemory,
    /// `ble_gatts_notify_custom` returned a NimBLE host error code.
    Notify(i32),
}

impl core::fmt::Display for TouchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            TouchError::NotReady => write!(
                f,
                "HID touch link not ready (need encrypted connected HID subscriber)"
            ),
            TouchError::NoMemory => write!(f, "NimBLE mbuf allocation failed"),
            TouchError::Notify(rc) => write!(f, "ble_gatts_notify_custom failed: rc={rc}"),
        }
    }
}

impl std::error::Error for TouchError {}

static TOUCH_ENCODER: Mutex<TouchEncoder> = Mutex::new(TouchEncoder::new());

/// Build a 7-byte touch report with duplicate-coordinate nudging and notify the HID peer.
#[allow(dead_code)]
pub fn send_touch(action: TouchAction) -> Result<(), TouchError> {
    let report = {
        let mut encoder = TOUCH_ENCODER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match action {
            TouchAction::Down { x, y } => encoder.down(x, y),
            TouchAction::Move { x, y } => encoder.move_to(x, y),
            TouchAction::Up => encoder.up(),
        }
    };
    notify_touch_report(&report)
}

/// Send an already-built 7-byte Report ID 1 notification to the encrypted HID subscriber.
///
/// The Report ID is carried by the Report Reference descriptor and is not prefixed to the
/// 7-byte GATT notification payload. `ble_gatts_notify_custom` takes ownership of the
/// mbuf and frees it on all paths (when GATT notify support is enabled).
#[allow(dead_code)]
pub fn notify_touch_report(report: &[u8; TOUCH_REPORT_LEN]) -> Result<(), TouchError> {
    gatt::set_input_report(*report);

    let (conn_handle, val_handle) = {
        let state = state();
        if state.input_report_val_handle == 0 {
            return Err(TouchError::NotReady);
        }
        let Some(peer) = state
            .peers
            .iter()
            .find(|peer| peer.encrypted && peer.hid_subscribed)
        else {
            return Err(TouchError::NotReady);
        };
        (peer.conn_handle, state.input_report_val_handle)
    };

    let om = unsafe {
        ble_hs_mbuf_from_flat(
            report.as_ptr() as *const c_void,
            TOUCH_REPORT_LEN as u16,
        )
    };
    if om.is_null() {
        return Err(TouchError::NoMemory);
    }

    let rc = unsafe { ble_gatts_notify_custom(conn_handle, val_handle, om) };
    if rc == 0 {
        Ok(())
    } else {
        Err(TouchError::Notify(rc as i32))
    }
}
