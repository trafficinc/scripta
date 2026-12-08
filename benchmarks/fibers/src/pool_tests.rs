use super::*;
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn finish(pool: &StackPool, source: &str, options: RuntimeOptions) -> Completion {
    pool.spawn(Rc::new(parse(source)), options).unwrap().drive()
}

#[test]
fn construction_and_sync_execution_never_allocate_a_stack() {
    let pool = StackPool::new(2, 1).unwrap();
    let initial = pool.stats();
    for _ in 0..20 {
        let result = pool.execute_sync(&parse("$answer=42;"), RuntimeOptions::default());
        result.outcome.unwrap();
        assert_eq!(result.answer, Some(Value::Int(42)));
    }
    assert_eq!(pool.stats(), initial);
    for (live, cached) in [(0, 0), (1, 2), (4097, 0)] {
        assert!(StackPool::new(live, cached).is_err());
    }
}

#[test]
fn exact_live_limit_rejects_plus_one_without_allocating_and_cache_stays_bounded() {
    let pool = StackPool::new(2, 1).unwrap();
    let program = Rc::new(parse("Probe::suspend(1);"));
    let mut first = pool
        .spawn(program.clone(), RuntimeOptions::default())
        .unwrap();
    let mut second = pool
        .spawn(program.clone(), RuntimeOptions::default())
        .unwrap();
    for fiber in [&mut first, &mut second] {
        assert!(
            fiber
                .resume(Resume::Value(Value::Null))
                .as_yield()
                .is_some()
        );
    }
    let full = pool.stats();
    assert_eq!(
        pool.spawn(program.clone(), RuntimeOptions::default())
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(pool.stats(), full);
    drop(first);
    drop(second);
    assert_eq!(pool.stats().live, 0);
    assert_eq!(pool.stats().cached, 1);
    let mut reused = pool.spawn(program, RuntimeOptions::default()).unwrap();
    reused.drive().outcome.unwrap();
    drop(reused);
    assert_eq!(pool.stats().allocations, 2);
    assert_eq!(pool.stats().reuses, 1);
    pool.clear();
    assert_eq!(pool.stats().cached, 0);
}

#[test]
fn successive_checkouts_get_fresh_globals_closures_output_and_limits() {
    let pool = StackPool::new(1, 1).unwrap();
    let first = finish(
        &pool,
        "$hidden='old'; function make() { return function () { return 7; }; } $f=make(); $answer=$f(); echo 'first';",
        RuntimeOptions::default(),
    );
    first.outcome.unwrap();
    assert_eq!(first.output, b"first");
    for source in ["$answer=$hidden;", "$answer=$f();", "$answer=make();"] {
        assert!(
            finish(&pool, source, RuntimeOptions::default())
                .outcome
                .is_err()
        );
    }
    for (limit, valid) in [(1, false), (2, true)] {
        let result = finish(
            &pool,
            "echo 'ab'; $answer=42;",
            RuntimeOptions {
                max_output_bytes: Some(limit),
                ..Default::default()
            },
        );
        assert_eq!(result.outcome.is_ok(), valid);
        if valid {
            assert_eq!(result.output, b"ab");
            assert_eq!(result.answer, Some(Value::Int(42)));
        }
    }
    assert_eq!(pool.stats().allocations, 1);
    assert_eq!(pool.stats().reuses, 5);
}

#[test]
fn cancellation_and_injected_errors_release_state_before_reuse() {
    let pool = StackPool::new(1, 1).unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let mut canceled = pool
        .spawn(
            Rc::new(parse(
                "$secret=7; try { Probe::suspend(1); } catch (Error $e) { $answer=99; }",
            )),
            RuntimeOptions {
                interrupt_flag: Some(flag.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        canceled
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    flag.store(true, Ordering::Relaxed);
    let completion = canceled
        .resume(Resume::Value(Value::Null))
        .as_return()
        .unwrap();
    assert!(completion.outcome.is_err());
    assert_ne!(completion.answer, Some(Value::Int(99)));
    drop(canceled);
    let mut errored = pool.spawn(Rc::new(parse("try { Probe::suspend(1); } catch (PoolError $e) { echo $e->name; } finally { echo ':done'; }")), RuntimeOptions::default()).unwrap();
    assert!(
        errored
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    let completion = errored
        .resume(Resume::Throw {
            kind: "PoolError".into(),
            message: "injected".into(),
        })
        .as_return()
        .unwrap();
    completion.outcome.unwrap();
    assert_eq!(completion.output, b"PoolError:done");
    drop(errored);
    let result = finish(&pool, "$answer=42;", RuntimeOptions::default());
    result.outcome.unwrap();
    assert_eq!(result.answer, Some(Value::Int(42)));
    assert!(result.output.is_empty());
    assert_eq!(pool.stats().allocations, 1);
}

#[test]
fn suspended_objects_drop_before_stack_is_cached_and_clearing_does_not_touch_live_fibers() {
    #[derive(Debug)]
    struct Tracked(Rc<Cell<usize>>);
    impl scr_runtime::NativeObject for Tracked {
        fn type_name(&self) -> &str {
            "Tracked"
        }
        fn get_property(&self, _: &str) -> Result<Value, String> {
            Err("no properties".into())
        }
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let pool = StackPool::new(2, 1).unwrap();
    let program = Rc::new(parse("$kept=Probe::suspend(1); Probe::suspend(2);"));
    let drops = Rc::new(Cell::new(0));
    let mut live = pool.spawn(program, RuntimeOptions::default()).unwrap();
    assert!(live.resume(Resume::Value(Value::Null)).as_yield().is_some());
    assert!(
        live.resume(Resume::Value(Value::NativeObject(Rc::new(Tracked(
            drops.clone()
        )))))
        .as_yield()
        .is_some()
    );
    let unstarted = pool
        .spawn(Rc::new(parse("$answer=0;")), RuntimeOptions::default())
        .unwrap();
    drop(unstarted);
    pool.clear();
    assert_eq!(pool.stats().live, 1);
    assert_eq!(drops.get(), 0);
    drop(live);
    assert_eq!(drops.get(), 1);
    assert_eq!(pool.stats().live, 0);
    assert_eq!(pool.stats().cached, 1);
    finish(&pool, "$answer=42;", RuntimeOptions::default())
        .outcome
        .unwrap();
    assert_eq!(drops.get(), 1);
}

#[test]
fn zero_cache_and_host_panic_discard_stacks_and_release_admission() {
    let pool = StackPool::new(1, 0).unwrap();
    for _ in 0..2 {
        finish(&pool, "$answer=1;", RuntimeOptions::default())
            .outcome
            .unwrap();
    }
    assert_eq!(pool.stats().cached, 0);
    assert_eq!(pool.stats().allocations, 2);
    let pool = StackPool::new(1, 1).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut fiber = pool
            .spawn(
                Rc::new(parse("Probe::suspend(1);")),
                RuntimeOptions::default(),
            )
            .unwrap();
        assert!(
            fiber
                .resume(Resume::Value(Value::Null))
                .as_yield()
                .is_some()
        );
        panic!("host panic");
    }));
    assert!(result.is_err());
    assert_eq!(pool.stats().live, 0);
    assert_eq!(pool.stats().cached, 0);
    finish(&pool, "$answer=42;", RuntimeOptions::default())
        .outcome
        .unwrap();
}

#[test]
fn explicit_preallocation_is_bounded_idempotent_and_first_checkout_reuses_it() {
    let pool = StackPool::new(3, 2).unwrap();
    assert_eq!(pool.stats().allocations, 0);
    pool.preallocate(2, None).unwrap();
    assert_eq!(
        pool.stats(),
        PoolStats {
            live: 0,
            cached: 2,
            allocations: 2,
            reuses: 0
        }
    );
    let full = pool.stats();
    pool.preallocate(2, None).unwrap();
    pool.preallocate(0, None).unwrap();
    assert_eq!(pool.stats(), full);
    assert!(pool.preallocate(3, None).is_err());
    assert_eq!(pool.stats(), full);
    finish(&pool, "$answer=42;", RuntimeOptions::default())
        .outcome
        .unwrap();
    assert_eq!(
        pool.stats(),
        PoolStats {
            live: 0,
            cached: 2,
            allocations: 2,
            reuses: 1
        }
    );
    pool.clear();
    assert_eq!(pool.stats().cached, 0);
    let disabled = StackPool::new(1, 0).unwrap();
    disabled.preallocate(0, None).unwrap();
    assert!(disabled.preallocate(1, None).is_err());
    assert_eq!(disabled.stats().allocations, 0);
}

#[test]
fn preallocation_cannot_exceed_the_total_bound_while_fibers_are_live() {
    let pool = StackPool::new(2, 2).unwrap();
    let live = pool
        .spawn(Rc::new(parse("$answer=1;")), RuntimeOptions::default())
        .unwrap();
    let before = pool.stats();
    assert!(pool.preallocate(2, None).is_err());
    assert_eq!(pool.stats(), before);
    pool.preallocate(1, None).unwrap();
    assert_eq!(pool.stats().live + pool.stats().cached, 2);
    drop(live);
    assert_eq!(pool.stats().cached, 2);
}

#[test]
fn prepared_admission_never_allocates_on_empty_cache_exhaustion_or_clear() {
    let pool = StackPool::new(4, 2).unwrap();
    let program = Rc::new(parse("Probe::suspend(1); $answer=42;"));
    let empty = pool.stats();
    assert_eq!(
        pool.spawn_prepared(program.clone(), RuntimeOptions::default())
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(pool.stats(), empty);
    pool.preallocate(2, None).unwrap();
    let mut first = pool
        .spawn_prepared(program.clone(), RuntimeOptions::default())
        .unwrap();
    let second = pool
        .spawn_prepared(program.clone(), RuntimeOptions::default())
        .unwrap();
    let exhausted = pool.stats();
    // Live capacity remains, but no prepared stack does: reject without fallback.
    assert_eq!(
        pool.spawn_prepared(program.clone(), RuntimeOptions::default())
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(pool.stats(), exhausted);
    first.drive().outcome.unwrap();
    drop(first);
    drop(second);
    let mut reused = pool
        .spawn_prepared(program.clone(), RuntimeOptions::default())
        .unwrap();
    reused.drive().outcome.unwrap();
    drop(reused);
    assert_eq!(pool.stats().allocations, 2);
    pool.clear();
    let cleared = pool.stats();
    assert!(
        pool.spawn_prepared(program, RuntimeOptions::default())
            .is_err()
    );
    assert_eq!(pool.stats(), cleared);
}

#[test]
fn failed_or_interrupted_preallocation_rolls_back_staged_stacks() {
    let pool = StackPool::new(3, 3).unwrap();
    pool.preallocate(1, None).unwrap();
    let mut attempts = 0;
    let error = pool
        .preallocate_with(3, None, || {
            attempts += 1;
            if attempts == 2 {
                return Err(io::Error::other("injected allocation failure"));
            }
            DefaultStack::new(SCRIPT_STACK_BYTES)
        })
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(
        pool.stats(),
        PoolStats {
            live: 0,
            cached: 1,
            allocations: 2,
            reuses: 0
        }
    );
    let flag = AtomicBool::new(true);
    let before = pool.stats();
    assert_eq!(
        pool.preallocate(3, Some(&flag)).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(pool.stats(), before);
    // One new stack cancels immediately before commit; two requested stacks
    // cancel at the checkpoint between allocations. Both preserve the old cache.
    for (index, target) in [2, 3].into_iter().enumerate() {
        flag.store(false, Ordering::Relaxed);
        let error = pool
            .preallocate_with(target, Some(&flag), || {
                let stack = DefaultStack::new(SCRIPT_STACK_BYTES)?;
                flag.store(true, Ordering::Relaxed);
                Ok(stack)
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            pool.stats(),
            PoolStats {
                live: 0,
                cached: 1,
                allocations: 3 + index,
                reuses: 0
            }
        );
    }
    // The original cached stack remains usable after both failures.
    finish(&pool, "$answer=42;", RuntimeOptions::default())
        .outcome
        .unwrap();
    assert_eq!(pool.stats().allocations, 4);
    assert_eq!(pool.stats().reuses, 1);
}
