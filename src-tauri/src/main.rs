//! 小彭友 Tauri 可执行入口。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    moye_markdown_ide_lib::run()
}
