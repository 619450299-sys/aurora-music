// Windows 发行版不弹控制台
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    aurora_music_lib::run();
}
