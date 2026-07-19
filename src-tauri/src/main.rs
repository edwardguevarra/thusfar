// Prevent a second console window from opening alongside the app on Windows in
// release builds. All real logic lives in the library crate (`thusfar_lib`).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    thusfar_lib::run();
}
