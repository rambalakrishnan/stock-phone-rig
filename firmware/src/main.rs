mod ble;
mod control;
mod gatt;
mod hid;

fn main() -> anyhow::Result<()> {
    // Patches the esp-idf-sys runtime shims; must be called once from main.
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    ble::run()
}
