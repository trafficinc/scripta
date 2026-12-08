fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().expect("usage: worker MODE [CASE]");
    let case = args.next().unwrap_or_else(|| "startup".into());
    assert!(args.next().is_none());
    let row = std::thread::Builder::new()
        .name("fiber-control".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || scr_runtime::run_native_fiber_probe(&mode, &case))
        .unwrap()
        .join()
        .expect("native-layout worker panic");
    println!("NATIVE_WORLD_BENCH {row}");
}

#[cfg(test)]
mod tests {
    #[test]
    fn ordinary_library_smoke_covers_fixtures_and_persistent_lifecycle() {
        let row = scr_runtime::run_native_fiber_probe("smoke", "startup");
        assert!(row.contains("native_world_smoke_v1"));
    }

    #[test]
    fn ordinary_library_lifecycle_profile_preserves_state() {
        let row = scr_runtime::run_native_fiber_probe("lifecycle_smoke", "startup");
        let row: serde_json::Value = serde_json::from_str(&row).unwrap();
        assert_eq!(row["phases"], 16);
        assert_eq!(row["protocol"], "native_lifecycle_smoke_v1");
    }

    #[test]
    fn ordinary_library_paired_smoke_checks_all_modes_and_orders() {
        let row = scr_runtime::run_native_fiber_probe("paired_smoke", "startup");
        let row: serde_json::Value = serde_json::from_str(&row).unwrap();
        assert_eq!(row["configurations"], 24);
        assert_eq!(row["protocol"], "native_paired_smoke_v1");
    }
}
