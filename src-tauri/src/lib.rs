mod commands;
mod layout;
pub mod mcp;
mod mft;
mod scan;
mod state;
mod update;

use std::sync::Arc;

use state::AppState;

pub fn run() {
    let state = Arc::new(AppState::new());
    tauri::Builder::default()
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::list_drives,
            commands::start_scan,
            commands::cancel_scan,
            commands::set_viewport,
            commands::toggle_pause,
            commands::set_show_flags,
            commands::set_frame_interval,
            commands::set_preview_root,
            commands::pick_folder,
            commands::layout_tree,
            commands::node_path,
            commands::reveal_node,
            commands::mcp_setup,
            commands::mcp_status,
            commands::install_mcp_dsh,
            commands::mcp_skill_content,
            commands::largest_files,
            commands::node_ancestors,
            update::check_update,
            update::download_update,
            update::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("Disk Sniffer 启动失败");
}
#[cfg(test)]
mod negative_ci_probe {
    #[test]
    fn should_fail_for_negative_verification() {
        let x = std::hint::black_box(1);
        assert_eq!(x, 2);
    }
}
