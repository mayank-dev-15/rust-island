#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod layout;
mod model;
mod physics;
mod render;
mod sensors;
mod ui;
mod window;

fn main() {
    if let Err(err) = window::run() {
        eprintln!("[rust-island] fatal: {err}");
        std::process::exit(1);
    }
}
