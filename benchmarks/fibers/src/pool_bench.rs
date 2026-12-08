use super::*;
use scripta_fiber_probe::{PoolStats, Resume, StackPool};

const MODES: [&str; 5] = ["direct", "lazy", "fresh", "first", "pooled"];
const MAX_CACHED: usize = 8;

fn stats(stats: PoolStats) -> serde_json::Value {
    serde_json::json!({"live":stats.live,"cached":stats.cached,"allocations":stats.allocations,"reuses":stats.reuses})
}

pub fn timing(case: &str, n: usize, samples: usize, warmups: usize, preparation_mode: u8) {
    let preallocation = preparation_mode != 0;
    let cached_only = preparation_mode == 2;
    let (source, expected) = source(case, n);
    let program = Rc::new(parse(&source));
    let warm_pool = StackPool::new(32, MAX_CACHED).unwrap();
    let lazy_pool = StackPool::new(32, MAX_CACHED).unwrap();
    // Prime only the warm mode. The separate first mode always starts empty,
    // including its measured observations after the timing warmups.
    warm_pool
        .spawn(Rc::new(parse("$answer=0;")), RuntimeOptions::default())
        .unwrap()
        .drive()
        .outcome
        .unwrap();
    let modes: &[&str] = if preallocation {
        &["direct", "lazy", "fresh", "first", "pooled", "prepared"]
    } else {
        &MODES
    };
    let mut observations = vec![Vec::new(); modes.len()];
    let mut preparation_ns = Vec::new();
    let mut prepared_total_ns = Vec::new();
    for trial in 0..warmups + samples {
        for offset in 0..modes.len() {
            let mode = (trial + offset) % modes.len();
            let first_pool = matches!(mode, 3 | 5).then(|| StackPool::new(32, MAX_CACHED).unwrap());
            let preparation_start = Instant::now();
            if mode == 5 {
                first_pool.as_ref().unwrap().preallocate(1, None).unwrap();
            }
            let start = Instant::now();
            let completion = match mode {
                0 => direct(black_box(&program), RuntimeOptions::default()),
                1 => lazy_pool.execute_sync(black_box(&program), RuntimeOptions::default()),
                2 => drive(&mut fiber(program.clone(), RuntimeOptions::default()).unwrap()),
                5 if cached_only => first_pool
                    .as_ref()
                    .unwrap()
                    .spawn_prepared(program.clone(), RuntimeOptions::default())
                    .unwrap()
                    .drive(),
                3 | 5 => first_pool
                    .as_ref()
                    .unwrap()
                    .spawn(program.clone(), RuntimeOptions::default())
                    .unwrap()
                    .drive(),
                4 => warm_pool
                    .spawn(program.clone(), RuntimeOptions::default())
                    .unwrap()
                    .drive(),
                _ => unreachable!(),
            };
            let end = Instant::now();
            let elapsed = end.duration_since(start).as_nanos();
            completion.outcome.unwrap();
            assert_eq!(completion.answer, Some(Value::Int(expected)));
            assert!(completion.output.is_empty());
            if let Some(pool) = first_pool {
                assert_eq!(
                    pool.stats(),
                    PoolStats {
                        live: 0,
                        cached: 1,
                        allocations: 1,
                        reuses: usize::from(mode == 5)
                    }
                );
                // Dropping the cold pool releases its cached stack outside timing.
                drop(pool);
            }
            if trial >= warmups {
                observations[mode].push(elapsed);
                if mode == 5 {
                    let total = end.duration_since(preparation_start).as_nanos();
                    preparation_ns.push(total - elapsed);
                    prepared_total_ns.push(total);
                }
            }
        }
    }
    assert_eq!(
        lazy_pool.stats(),
        PoolStats {
            live: 0,
            cached: 0,
            allocations: 0,
            reuses: 0
        }
    );
    assert_eq!(
        warm_pool.stats(),
        PoolStats {
            live: 0,
            cached: 1,
            allocations: 1,
            reuses: samples + warmups
        }
    );
    let mut timings: serde_json::Map<String, serde_json::Value> = modes
        .iter()
        .zip(observations)
        .map(|(&mode, values)| (mode.to_owned(), serde_json::json!(values)))
        .collect();
    if preallocation {
        timings.insert("preparation".to_owned(), serde_json::json!(preparation_ns));
        timings.insert(
            "prepared_total".to_owned(),
            serde_json::json!(prepared_total_ns),
        );
    }
    println!(
        "{}",
        serde_json::json!({"protocol":if cached_only {"stack_pool_v4"} else if preallocation {"stack_pool_v3"} else {"stack_pool_v2"},"prepared_admission":if cached_only {"cached_only"} else {"allows_allocation"},"case":case,"iterations":n,"samples":samples,"warmups":warmups,"debug_assertions":cfg!(debug_assertions),"stack_bytes":SCRIPT_STACK_BYTES,"max_cached":MAX_CACHED,"observations_ns":timings,"lazy_pool":stats(lazy_pool.stats()),"warm_pool":stats(warm_pool.stats()),"source":source})
    );
}

pub fn memory(case: &str, count: usize) {
    assert!(matches!(case, "lazy" | "pooled" | "prepared" | "ready"));
    if case == "ready" {
        assert_eq!(count, MAX_CACHED);
    }
    let pool = StackPool::new(count, MAX_CACHED.min(count)).unwrap();
    let program = Rc::new(parse(
        "function inner() { return Probe::suspend(1); } $answer=inner();",
    ));
    let mut fibers = Vec::new();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut checkpoint = |name, retained| {
        println!(
            "{}",
            serde_json::json!({"checkpoint":name,"count":retained,"pool":stats(pool.stats()),"max_live":count,"max_cached":MAX_CACHED.min(count),"configured_stack_bytes_each":SCRIPT_STACK_BYTES})
        );
        io::stdout().flush().unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "continue");
    };
    checkpoint("before", 0);
    if matches!(case, "prepared" | "ready") {
        pool.preallocate(MAX_CACHED.min(count), None).unwrap();
        checkpoint("prepared", 0);
    }
    for _ in 0..count {
        if case == "lazy" {
            let result = pool.execute_sync(&program, RuntimeOptions::default());
            result.outcome.unwrap();
            assert_eq!(result.answer, Some(Value::Int(1)));
        } else {
            let mut fiber = if case == "ready" {
                pool.spawn_prepared(program.clone(), RuntimeOptions::default())
            } else {
                pool.spawn(program.clone(), RuntimeOptions::default())
            }
            .unwrap();
            assert_eq!(
                fiber.resume(Resume::Value(Value::Null)).as_yield(),
                Some(Value::Int(1))
            );
            fibers.push(fiber);
        }
    }
    if case == "ready" {
        let full = pool.stats();
        assert_eq!(
            pool.spawn_prepared(program.clone(), RuntimeOptions::default())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(pool.stats(), full);
    }
    checkpoint("retained", count);
    while let Some(mut fiber) = fibers.pop() {
        fiber.drive().outcome.unwrap();
    }
    assert_eq!(pool.stats().live, 0);
    assert_eq!(
        pool.stats().cached,
        if case == "lazy" {
            0
        } else {
            MAX_CACHED.min(count)
        }
    );
    checkpoint("cached", 0);
    pool.clear();
    assert_eq!(pool.stats().cached, 0);
    checkpoint("dropped", 0);
}

pub fn setup(count: usize, samples: usize, warmups: usize) {
    assert!((1..=MAX_CACHED).contains(&count));
    let mut observations = Vec::new();
    for trial in 0..samples + warmups {
        let pool = StackPool::new(32, MAX_CACHED).unwrap();
        let start = Instant::now();
        pool.preallocate(count, None).unwrap();
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(
            pool.stats(),
            PoolStats {
                live: 0,
                cached: count,
                allocations: count,
                reuses: 0
            }
        );
        if trial >= warmups {
            observations.push(elapsed);
        }
        // Prepared stacks remain cached through the measurement; disposal follows.
        drop(pool);
    }
    println!(
        "{}",
        serde_json::json!({"protocol":"stack_setup_v4","count":count,"samples":samples,"warmups":warmups,"debug_assertions":cfg!(debug_assertions),"stack_bytes":SCRIPT_STACK_BYTES,"observations_ns":observations})
    );
}
