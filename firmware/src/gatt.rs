//! Raw NimBLE GATT service table and custom attribute access callback for HOGP.
//!
//! The service table is a `'static` raw `ble_gatt_svc_def` tree wrapped in `Sync` types,
//! because esp-idf-svc's safe GATT builders cannot attach custom descriptors (Report
//! Reference 0x2908) to characteristics. `BleDriver::new_with_services` still owns the
//! table reference, installs the registration trampoline, and starts NimBLE normally.

use core::ffi::{c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr;
use std::sync::{Mutex, MutexGuard};

use esp_idf_svc::sys::{
    ble_gatt_access_ctxt, ble_gatt_chr_def, ble_gatt_chr_flags, ble_gatt_dsc_def,
    ble_gatt_svc_def, ble_hs_mbuf_to_flat, ble_uuid16_t, ble_uuid128_t, ble_uuid_t, os_mbuf,
    BLE_ATT_ERR_INSUFFICIENT_RES, BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN,
    BLE_ATT_ERR_READ_NOT_PERMITTED, BLE_ATT_ERR_UNLIKELY, BLE_ATT_ERR_VALUE_NOT_ALLOWED,
    BLE_ATT_ERR_WRITE_NOT_PERMITTED, BLE_ATT_F_READ, BLE_ATT_F_READ_ENC,
    BLE_GATT_ACCESS_OP_READ_CHR, BLE_GATT_ACCESS_OP_READ_DSC, BLE_GATT_ACCESS_OP_WRITE_CHR,
    BLE_GATT_ACCESS_OP_WRITE_DSC, BLE_GATT_CHR_F_NOTIFY, BLE_GATT_CHR_F_NOTIFY_INDICATE_ENC,
    BLE_GATT_CHR_F_READ, BLE_GATT_CHR_F_READ_ENC, BLE_GATT_CHR_F_WRITE,
    BLE_GATT_CHR_F_WRITE_ENC, BLE_GATT_CHR_F_WRITE_NO_RSP, BLE_GATT_SVC_TYPE_PRIMARY,
    BLE_UUID_TYPE_16, BLE_UUID_TYPE_128,
};

// ---------------------------------------------------------------------------
// Service / characteristic / descriptor UUIDs
// ---------------------------------------------------------------------------

pub const HID_SERVICE_UUID: u16 = 0x1812;
pub const HID_INFORMATION_UUID: u16 = 0x2A4A;
pub const HID_REPORT_MAP_UUID: u16 = 0x2A4B;
pub const HID_CONTROL_POINT_UUID: u16 = 0x2A4C;
pub const HID_REPORT_UUID: u16 = 0x2A4D;
pub const HID_PROTOCOL_MODE_UUID: u16 = 0x2A4E;
pub const REPORT_REFERENCE_UUID: u16 = 0x2908;

pub const DEVICE_INFORMATION_SERVICE_UUID: u16 = 0x180A;
pub const DIS_MANUFACTURER_NAME_UUID: u16 = 0x2A29;
pub const DIS_MODEL_NUMBER_UUID: u16 = 0x2A24;
pub const DIS_SERIAL_NUMBER_UUID: u16 = 0x2A25;
pub const DIS_FIRMWARE_REVISION_UUID: u16 = 0x2A26;
pub const DIS_HARDWARE_REVISION_UUID: u16 = 0x2A27;
pub const DIS_SOFTWARE_REVISION_UUID: u16 = 0x2A28;
pub const DIS_PNP_ID_UUID: u16 = 0x2A50;

pub const BATTERY_SERVICE_UUID: u16 = 0x180F;
pub const BATTERY_LEVEL_UUID: u16 = 0x2A19;

/// 128-bit control-service UUID advertised alongside HOGP.
///
/// Stored in NimBLE little-endian byte order (least significant byte first), matching
/// `BleUuid::uuid128(...).to_le_bytes()` and the advertising 128-bit UUID list.
pub const CONTROL_SERVICE_UUID_LE: [u8; 16] = [
    0x57, 0xE3, 0xA6, 0xB1, 0xD8, 0x2F, 0x04, 0x9C, 0x7A, 0x4E, 0x1D, 0x5B, 0x2A, 0x3C, 0x6F,
    0x8E,
];

/// Control RX characteristic (write / write-without-response, encrypted).
///
/// Derived from the service UUID base with the least significant byte changed to 0x58.
pub const CONTROL_RX_UUID_LE: [u8; 16] = [
    0x58, 0xE3, 0xA6, 0xB1, 0xD8, 0x2F, 0x04, 0x9C, 0x7A, 0x4E, 0x1D, 0x5B, 0x2A, 0x3C, 0x6F,
    0x8E,
];

/// Control TX characteristic (notify, encrypted). Derived from the service UUID base with
/// the least significant byte changed to 0x59.
pub const CONTROL_TX_UUID_LE: [u8; 16] = [
    0x59, 0xE3, 0xA6, 0xB1, 0xD8, 0x2F, 0x04, 0x9C, 0x7A, 0x4E, 0x1D, 0x5B, 0x2A, 0x3C, 0x6F,
    0x8E,
];

/// Maximum ATT write payload accepted on the control RX characteristic.
pub const CONTROL_WRITE_MAX: usize = 520;

const fn uuid16(value: u16) -> ble_uuid16_t {
    ble_uuid16_t {
        u: ble_uuid_t {
            type_: BLE_UUID_TYPE_16 as u8,
        },
        value,
    }
}

const fn uuid128(value: [u8; 16]) -> ble_uuid128_t {
    ble_uuid128_t {
        u: ble_uuid_t {
            type_: BLE_UUID_TYPE_128 as u8,
        },
        value,
    }
}

static UUID_HID_SERVICE: ble_uuid16_t = uuid16(HID_SERVICE_UUID);
static UUID_HID_INFORMATION: ble_uuid16_t = uuid16(HID_INFORMATION_UUID);
static UUID_HID_REPORT_MAP: ble_uuid16_t = uuid16(HID_REPORT_MAP_UUID);
static UUID_HID_CONTROL_POINT: ble_uuid16_t = uuid16(HID_CONTROL_POINT_UUID);
static UUID_HID_REPORT: ble_uuid16_t = uuid16(HID_REPORT_UUID);
static UUID_HID_PROTOCOL_MODE: ble_uuid16_t = uuid16(HID_PROTOCOL_MODE_UUID);
static UUID_REPORT_REFERENCE: ble_uuid16_t = uuid16(REPORT_REFERENCE_UUID);

static UUID_DIS_SERVICE: ble_uuid16_t = uuid16(DEVICE_INFORMATION_SERVICE_UUID);
static UUID_DIS_MANUFACTURER_NAME: ble_uuid16_t = uuid16(DIS_MANUFACTURER_NAME_UUID);
static UUID_DIS_MODEL_NUMBER: ble_uuid16_t = uuid16(DIS_MODEL_NUMBER_UUID);
static UUID_DIS_SERIAL_NUMBER: ble_uuid16_t = uuid16(DIS_SERIAL_NUMBER_UUID);
static UUID_DIS_FIRMWARE_REVISION: ble_uuid16_t = uuid16(DIS_FIRMWARE_REVISION_UUID);
static UUID_DIS_HARDWARE_REVISION: ble_uuid16_t = uuid16(DIS_HARDWARE_REVISION_UUID);
static UUID_DIS_SOFTWARE_REVISION: ble_uuid16_t = uuid16(DIS_SOFTWARE_REVISION_UUID);
static UUID_DIS_PNP_ID: ble_uuid16_t = uuid16(DIS_PNP_ID_UUID);

static UUID_BATTERY_SERVICE: ble_uuid16_t = uuid16(BATTERY_SERVICE_UUID);
static UUID_BATTERY_LEVEL: ble_uuid16_t = uuid16(BATTERY_LEVEL_UUID);

static UUID_CONTROL_SERVICE: ble_uuid128_t = uuid128(CONTROL_SERVICE_UUID_LE);
static UUID_CONTROL_RX: ble_uuid128_t = uuid128(CONTROL_RX_UUID_LE);
static UUID_CONTROL_TX: ble_uuid128_t = uuid128(CONTROL_TX_UUID_LE);

// ---------------------------------------------------------------------------
// Static attribute values and mutable report/protocol state
// ---------------------------------------------------------------------------

/// HID Information: bcdHID 1.11, country code 0, flags = RemoteWake | NormallyConnectable.
const HID_INFORMATION_VALUE: [u8; 4] = [0x11, 0x01, 0x00, 0x03];

/// Feature Report (Report ID 1): Contact Count Maximum = 1.
const FEATURE_REPORT_VALUE: [u8; 1] = [0x01];

/// Report Reference descriptors: [Report ID, Report Type].
const REPORT_REF_INPUT_VALUE: [u8; 2] = [0x01, 0x01]; // Input
const REPORT_REF_FEATURE_VALUE: [u8; 2] = [0x01, 0x03]; // Feature

// Device Information generic values (no distinctive/emulator-style identity).
const DIS_MANUFACTURER_NAME_VALUE: &[u8] = b"Espressif";
const DIS_MODEL_NUMBER_VALUE: &[u8] = b"ESP32-S3 HID Touch";
const DIS_SERIAL_NUMBER_VALUE: &[u8] = b"0001";
const DIS_FIRMWARE_REVISION_VALUE: &[u8] = b"1.0.0";
const DIS_HARDWARE_REVISION_VALUE: &[u8] = b"1.0";
const DIS_SOFTWARE_REVISION_VALUE: &[u8] = b"1.0";
// PnP ID: VID source 0x02 (USB-IF), VID 0x303A (Espressif), PID 0x0001, version 0x0100.
const DIS_PNP_ID_VALUE: [u8; 7] = [0x02, 0x3A, 0x30, 0x01, 0x00, 0x00, 0x01];

/// Battery Service level 100% (USB-powered; no battery measurement in v1).
const BATTERY_LEVEL_VALUE: [u8; 1] = [100];

static INPUT_REPORT_VALUE: Mutex<[u8; 7]> = Mutex::new([0; 7]);
static PROTOCOL_MODE_VALUE: Mutex<u8> = Mutex::new(1); // Report Protocol
static HID_CONTROL_POINT_VALUE: Mutex<u8> = Mutex::new(0); // Suspend (ignored/no-op)

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Update the characteristic value exposed on a GATT read of Report ID 1.
pub fn set_input_report(report: [u8; 7]) {
    *lock(&INPUT_REPORT_VALUE) = report;
}

// ---------------------------------------------------------------------------
// Attribute argument tags and raw GATT definitions
// ---------------------------------------------------------------------------

#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttrId {
    HidInfo = 1,
    ReportMap,
    HidControlPoint,
    ProtocolMode,
    InputReport,
    FeatureReport,
    ReportRefInput,
    ReportRefFeature,
    DisManufacturer,
    DisModel,
    DisSerial,
    DisFirmware,
    DisHardware,
    DisSoftware,
    DisPnp,
    BatteryLevel,
    ControlRx,
    ControlTx,
}

const fn attr_arg(id: AttrId) -> *mut c_void {
    id as usize as *mut c_void
}

fn attr_id(arg: *mut c_void) -> Option<AttrId> {
    if arg.is_null() {
        return None;
    }
    match arg as usize {
        1 => Some(AttrId::HidInfo),
        2 => Some(AttrId::ReportMap),
        3 => Some(AttrId::HidControlPoint),
        4 => Some(AttrId::ProtocolMode),
        5 => Some(AttrId::InputReport),
        6 => Some(AttrId::FeatureReport),
        7 => Some(AttrId::ReportRefInput),
        8 => Some(AttrId::ReportRefFeature),
        9 => Some(AttrId::DisManufacturer),
        10 => Some(AttrId::DisModel),
        11 => Some(AttrId::DisSerial),
        12 => Some(AttrId::DisFirmware),
        13 => Some(AttrId::DisHardware),
        14 => Some(AttrId::DisSoftware),
        15 => Some(AttrId::DisPnp),
        16 => Some(AttrId::BatteryLevel),
        17 => Some(AttrId::ControlRx),
        18 => Some(AttrId::ControlTx),
        _ => None,
    }
}

// HID characteristics require an encrypted link (HOGP). The HID Control Point and Protocol
// Mode characteristics advertise Write Without Response per HOGP. The report input
// characteristic's CCCD write is also encrypted (NotifyIndicateEnc); NimBLE adds the CCCD
// automatically.
const HID_READ_FLAGS: ble_gatt_chr_flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_READ_ENC;
const HID_WRITE_FLAGS: ble_gatt_chr_flags =
    BLE_GATT_CHR_F_WRITE_NO_RSP | BLE_GATT_CHR_F_WRITE_ENC;
const HID_PROTOCOL_FLAGS: ble_gatt_chr_flags = HID_READ_FLAGS | HID_WRITE_FLAGS;
const HID_INPUT_REPORT_FLAGS: ble_gatt_chr_flags = BLE_GATT_CHR_F_READ
    | BLE_GATT_CHR_F_READ_ENC
    | BLE_GATT_CHR_F_NOTIFY
    | BLE_GATT_CHR_F_NOTIFY_INDICATE_ENC;
const CONTROL_RX_FLAGS: ble_gatt_chr_flags =
    BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_NO_RSP | BLE_GATT_CHR_F_WRITE_ENC;
const CONTROL_TX_FLAGS: ble_gatt_chr_flags =
    BLE_GATT_CHR_F_NOTIFY | BLE_GATT_CHR_F_NOTIFY_INDICATE_ENC;
const DIS_READ_FLAGS: ble_gatt_chr_flags = BLE_GATT_CHR_F_READ;
const REPORT_REF_ATT_FLAGS: u8 = (BLE_ATT_F_READ | BLE_ATT_F_READ_ENC) as u8;

const ZERO_SVC: ble_gatt_svc_def = unsafe { MaybeUninit::zeroed().assume_init() };
const ZERO_CHR: ble_gatt_chr_def = unsafe { MaybeUninit::zeroed().assume_init() };
const ZERO_DSC: ble_gatt_dsc_def = unsafe { MaybeUninit::zeroed().assume_init() };

const fn chr_def(
    uuid: *const ble_uuid_t,
    flags: ble_gatt_chr_flags,
    arg: AttrId,
    descriptors: *mut ble_gatt_dsc_def,
) -> ble_gatt_chr_def {
    ble_gatt_chr_def {
        uuid,
        access_cb: Some(gatt_access),
        arg: attr_arg(arg),
        descriptors,
        flags,
        ..ZERO_CHR
    }
}

const fn dsc_def(uuid: *const ble_uuid_t, att_flags: u8, arg: AttrId) -> ble_gatt_dsc_def {
    ble_gatt_dsc_def {
        uuid,
        att_flags,
        access_cb: Some(gatt_access),
        arg: attr_arg(arg),
        ..ZERO_DSC
    }
}

const fn svc_def(
    uuid: *const ble_uuid_t,
    characteristics: *const ble_gatt_chr_def,
) -> ble_gatt_svc_def {
    ble_gatt_svc_def {
        type_: BLE_GATT_SVC_TYPE_PRIMARY as u8,
        uuid,
        characteristics,
        ..ZERO_SVC
    }
}

/// Sync wrapper for a descriptor array so it can live in a `static`.
#[repr(transparent)]
struct SyncDscDefs<const N: usize>([ble_gatt_dsc_def; N]);

// SAFETY: the array only holds raw pointers to other `'static` items in this module and is
// consumed read-only by NimBLE registration/access code.
unsafe impl<const N: usize> Sync for SyncDscDefs<N> {}

impl<const N: usize> SyncDscDefs<N> {
    const fn new(defs: [ble_gatt_dsc_def; N]) -> Self {
        Self(defs)
    }

    const fn as_mut_ptr(&self) -> *mut ble_gatt_dsc_def {
        self.0.as_ptr() as *mut ble_gatt_dsc_def
    }
}

/// Sync wrapper for a characteristic array so it can live in a `static`.
#[repr(transparent)]
struct SyncChrDefs<const N: usize>([ble_gatt_chr_def; N]);

// SAFETY: see `SyncDscDefs`.
unsafe impl<const N: usize> Sync for SyncChrDefs<N> {}

impl<const N: usize> SyncChrDefs<N> {
    const fn new(defs: [ble_gatt_chr_def; N]) -> Self {
        Self(defs)
    }

    const fn as_ptr(&self) -> *const ble_gatt_chr_def {
        self.0.as_ptr()
    }
}

/// Null-terminated, `'static` raw NimBLE GATT service table wrapper (`Sync`).
#[repr(transparent)]
pub struct SyncGattServices<const N: usize>([ble_gatt_svc_def; N]);

// SAFETY: all pointers in the table target other `'static` items in this module; NimBLE only
// reads the table (assigned attribute handles are reported via registration events).
unsafe impl<const N: usize> Sync for SyncGattServices<N> {}

impl<const N: usize> SyncGattServices<N> {
    const fn new(defs: [ble_gatt_svc_def; N]) -> Self {
        Self(defs)
    }
}

impl<const N: usize> AsRef<[ble_gatt_svc_def]> for SyncGattServices<N> {
    fn as_ref(&self) -> &[ble_gatt_svc_def] {
        &self.0
    }
}

static HID_INPUT_REPORT_DSCS: SyncDscDefs<2> = SyncDscDefs::new([
    dsc_def(
        &UUID_REPORT_REFERENCE as *const ble_uuid16_t as *const ble_uuid_t,
        REPORT_REF_ATT_FLAGS,
        AttrId::ReportRefInput,
    ),
    ZERO_DSC,
]);

static HID_FEATURE_REPORT_DSCS: SyncDscDefs<2> = SyncDscDefs::new([
    dsc_def(
        &UUID_REPORT_REFERENCE as *const ble_uuid16_t as *const ble_uuid_t,
        REPORT_REF_ATT_FLAGS,
        AttrId::ReportRefFeature,
    ),
    ZERO_DSC,
]);

static HID_CHARACTERISTICS: SyncChrDefs<7> = SyncChrDefs::new([
    chr_def(
        &UUID_HID_INFORMATION as *const ble_uuid16_t as *const ble_uuid_t,
        HID_READ_FLAGS,
        AttrId::HidInfo,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_HID_REPORT_MAP as *const ble_uuid16_t as *const ble_uuid_t,
        HID_READ_FLAGS,
        AttrId::ReportMap,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_HID_CONTROL_POINT as *const ble_uuid16_t as *const ble_uuid_t,
        HID_WRITE_FLAGS,
        AttrId::HidControlPoint,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_HID_PROTOCOL_MODE as *const ble_uuid16_t as *const ble_uuid_t,
        HID_PROTOCOL_FLAGS,
        AttrId::ProtocolMode,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_HID_REPORT as *const ble_uuid16_t as *const ble_uuid_t,
        HID_INPUT_REPORT_FLAGS,
        AttrId::InputReport,
        HID_INPUT_REPORT_DSCS.as_mut_ptr(),
    ),
    chr_def(
        &UUID_HID_REPORT as *const ble_uuid16_t as *const ble_uuid_t,
        HID_READ_FLAGS,
        AttrId::FeatureReport,
        HID_FEATURE_REPORT_DSCS.as_mut_ptr(),
    ),
    ZERO_CHR,
]);

static DIS_CHARACTERISTICS: SyncChrDefs<8> = SyncChrDefs::new([
    chr_def(
        &UUID_DIS_MANUFACTURER_NAME as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisManufacturer,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_MODEL_NUMBER as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisModel,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_SERIAL_NUMBER as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisSerial,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_FIRMWARE_REVISION as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisFirmware,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_HARDWARE_REVISION as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisHardware,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_SOFTWARE_REVISION as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisSoftware,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_DIS_PNP_ID as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::DisPnp,
        ptr::null_mut(),
    ),
    ZERO_CHR,
]);

static BATTERY_CHARACTERISTICS: SyncChrDefs<2> = SyncChrDefs::new([
    chr_def(
        &UUID_BATTERY_LEVEL as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_READ_FLAGS,
        AttrId::BatteryLevel,
        ptr::null_mut(),
    ),
    ZERO_CHR,
]);

static CONTROL_CHARACTERISTICS: SyncChrDefs<3> = SyncChrDefs::new([
    chr_def(
        &UUID_CONTROL_RX.u as *const ble_uuid_t,
        CONTROL_RX_FLAGS,
        AttrId::ControlRx,
        ptr::null_mut(),
    ),
    chr_def(
        &UUID_CONTROL_TX.u as *const ble_uuid_t,
        CONTROL_TX_FLAGS,
        AttrId::ControlTx,
        ptr::null_mut(),
    ),
    ZERO_CHR,
]);

/// Null-terminated HOGP + DIS + Battery + control service table for
/// `BleDriver::new_with_services`.
pub static SERVICES: SyncGattServices<5> = SyncGattServices::new([
    svc_def(
        &UUID_HID_SERVICE as *const ble_uuid16_t as *const ble_uuid_t,
        HID_CHARACTERISTICS.as_ptr(),
    ),
    svc_def(
        &UUID_DIS_SERVICE as *const ble_uuid16_t as *const ble_uuid_t,
        DIS_CHARACTERISTICS.as_ptr(),
    ),
    svc_def(
        &UUID_BATTERY_SERVICE as *const ble_uuid16_t as *const ble_uuid_t,
        BATTERY_CHARACTERISTICS.as_ptr(),
    ),
    svc_def(
        &UUID_CONTROL_SERVICE.u as *const ble_uuid_t,
        CONTROL_CHARACTERISTICS.as_ptr(),
    ),
    ZERO_SVC,
]);

// ---------------------------------------------------------------------------
// Custom raw GATT access callback
// ---------------------------------------------------------------------------

// On ESP-IDF chips where the NimBLE controller is embedded in ROM, `os_mbuf_append` is
// redirected to `r_os_mbuf_append`; on ESP32-S3 the ordinary `os_mbuf_append` symbol is used.
extern "C" {
    #[cfg_attr(
        all(esp_idf_soc_esp_nimble_controller, esp_idf_bt_controller_enabled),
        link_name = "r_os_mbuf_append"
    )]
    fn os_mbuf_append(m: *mut os_mbuf, data: *const c_void, len: u16) -> c_int;
}

/// Access callback for every characteristic and descriptor in `SERVICES`.
///
/// Handles READ_CHR, READ_DSC, WRITE_CHR and WRITE_DSC. Reads always append the complete
/// attribute value; NimBLE itself slices long reads (e.g. the 87-byte Report Map) by offset.
unsafe extern "C" fn gatt_access(
    conn_handle: u16,
    _attr_handle: u16,
    ctxt: *mut ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    if ctxt.is_null() {
        return BLE_ATT_ERR_UNLIKELY as c_int;
    }

    let Some(id) = attr_id(arg) else {
        return BLE_ATT_ERR_UNLIKELY as c_int;
    };

    let op = unsafe { (*ctxt).op } as u32;
    let om = unsafe { (*ctxt).om };

    match op {
        BLE_GATT_ACCESS_OP_READ_CHR => unsafe { read_chr(om, id) },
        BLE_GATT_ACCESS_OP_READ_DSC => unsafe { read_dsc(om, id) },
        BLE_GATT_ACCESS_OP_WRITE_CHR => unsafe { write_chr(om, id, conn_handle) },
        BLE_GATT_ACCESS_OP_WRITE_DSC => unsafe { write_dsc(om, id) },
        _ => BLE_ATT_ERR_UNLIKELY as c_int,
    }
}

unsafe fn append_value(om: *mut os_mbuf, value: &[u8]) -> c_int {
    if om.is_null() {
        return BLE_ATT_ERR_UNLIKELY as c_int;
    }

    let rc = unsafe {
        os_mbuf_append(
            om,
            value.as_ptr() as *const c_void,
            value.len() as u16,
        )
    };
    if rc == 0 {
        0
    } else {
        BLE_ATT_ERR_UNLIKELY as c_int
    }
}

unsafe fn read_chr(om: *mut os_mbuf, id: AttrId) -> c_int {
    match id {
        AttrId::HidInfo => unsafe { append_value(om, &HID_INFORMATION_VALUE) },
        AttrId::ReportMap => unsafe { append_value(om, crate::hid::TOUCH_REPORT_MAP) },
        AttrId::HidControlPoint => BLE_ATT_ERR_READ_NOT_PERMITTED as c_int,
        AttrId::ProtocolMode => {
            let value = *lock(&PROTOCOL_MODE_VALUE);
            unsafe { append_value(om, &[value]) }
        }
        AttrId::InputReport => {
            let value = *lock(&INPUT_REPORT_VALUE);
            unsafe { append_value(om, &value) }
        }
        AttrId::FeatureReport => unsafe { append_value(om, &FEATURE_REPORT_VALUE) },
        AttrId::DisManufacturer => unsafe { append_value(om, DIS_MANUFACTURER_NAME_VALUE) },
        AttrId::DisModel => unsafe { append_value(om, DIS_MODEL_NUMBER_VALUE) },
        AttrId::DisSerial => unsafe { append_value(om, DIS_SERIAL_NUMBER_VALUE) },
        AttrId::DisFirmware => unsafe { append_value(om, DIS_FIRMWARE_REVISION_VALUE) },
        AttrId::DisHardware => unsafe { append_value(om, DIS_HARDWARE_REVISION_VALUE) },
        AttrId::DisSoftware => unsafe { append_value(om, DIS_SOFTWARE_REVISION_VALUE) },
        AttrId::DisPnp => unsafe { append_value(om, &DIS_PNP_ID_VALUE) },
        AttrId::BatteryLevel => unsafe { append_value(om, &BATTERY_LEVEL_VALUE) },
        AttrId::ReportRefInput
        | AttrId::ReportRefFeature
        | AttrId::ControlRx
        | AttrId::ControlTx => BLE_ATT_ERR_READ_NOT_PERMITTED as c_int,
    }
}

unsafe fn read_dsc(om: *mut os_mbuf, id: AttrId) -> c_int {
    match id {
        AttrId::ReportRefInput => unsafe { append_value(om, &REPORT_REF_INPUT_VALUE) },
        AttrId::ReportRefFeature => unsafe { append_value(om, &REPORT_REF_FEATURE_VALUE) },
        _ => BLE_ATT_ERR_UNLIKELY as c_int,
    }
}

/// Copy an incoming write mbuf to `buf`, returning the number of bytes copied.
unsafe fn flatten_write(om: *mut os_mbuf, buf: &mut [u8]) -> Option<usize> {
    if om.is_null() {
        return None;
    }

    let mut copied: u16 = 0;
    let rc = unsafe {
        ble_hs_mbuf_to_flat(
            om,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u16,
            &mut copied,
        )
    };
    if rc == 0 && (copied as usize) <= buf.len() {
        Some(copied as usize)
    } else {
        None
    }
}

unsafe fn write_chr(om: *mut os_mbuf, id: AttrId, conn_handle: u16) -> c_int {
    if id == AttrId::ControlRx {
        let mut buf = [0u8; CONTROL_WRITE_MAX];
        let Some(len) = (unsafe { flatten_write(om, &mut buf) }) else {
            return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int;
        };
        return if crate::control::enqueue_rx(conn_handle, &buf[..len]) {
            0
        } else {
            BLE_ATT_ERR_INSUFFICIENT_RES as c_int
        };
    }

    let mut buf = [0u8; 32];
    let Some(len) = (unsafe { flatten_write(om, &mut buf) }) else {
        return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int;
    };

    match id {
        AttrId::ProtocolMode => {
            if len != 1 {
                return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int;
            }
            let value = buf[0];
            if value > 1 {
                return BLE_ATT_ERR_VALUE_NOT_ALLOWED as c_int;
            }
            *lock(&PROTOCOL_MODE_VALUE) = value;
            0
        }
        AttrId::HidControlPoint => {
            if len != 1 {
                return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int;
            }
            let value = buf[0];
            if value > 1 {
                return BLE_ATT_ERR_VALUE_NOT_ALLOWED as c_int;
            }
            // 0 = Suspend, 1 = Exit Suspend; no-op for this HOGP milestone.
            *lock(&HID_CONTROL_POINT_VALUE) = value;
            0
        }
        _ => BLE_ATT_ERR_WRITE_NOT_PERMITTED as c_int,
    }
}

unsafe fn write_dsc(om: *mut os_mbuf, _id: AttrId) -> c_int {
    // Our custom descriptors (Report Reference 0x2908) are read-only; still consume the
    // incoming mbuf so WRITE_DSC is fully handled.
    let mut buf = [0u8; 32];
    let _ = unsafe { flatten_write(om, &mut buf) };
    BLE_ATT_ERR_WRITE_NOT_PERMITTED as c_int
}
