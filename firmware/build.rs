fn main() {
    println!("cargo::rustc-check-cfg=cfg(esp_idf_soc_esp_nimble_controller)");
    println!("cargo::rustc-check-cfg=cfg(esp_idf_bt_controller_enabled)");
    embuild::espidf::sysenv::output();
}
