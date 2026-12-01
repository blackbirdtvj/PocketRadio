fn main() {
    println!("cargo::rustc-check-cfg=cfg(esp_idf_bt_ctrl_lpclk_sel_ext_32k_xtal)");
    embuild::espidf::sysenv::output();
}
