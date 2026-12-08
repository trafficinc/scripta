//! Isolated cache-hit component timing; not an execution acceptance result.
use super::*;
use serde_json::json;
use std::{hint::black_box, time::Instant};

pub(super) fn measure() -> serde_json::Value {
    let (mut owner, shared, root) = setup(
        "function task(){return 42;}function entry(){return Probe::cacheProfile();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let session = select::persistent::Session::new(&owner, root);
    let target = owner.get_callable("task").unwrap();
    let proof = session.prepare(&owner, &target).unwrap();
    let weak = Rc::downgrade(&session);
    let observations = Rc::new(RefCell::new(Vec::new()));
    let result = observations.clone();
    owner
        .register(
            "Probe::cacheProfile",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Int),
                move |context, _| {
                    let session = weak.upgrade().unwrap();
                    for trial in 0..56 {
                        let start = Instant::now();
                        for _ in 0..8192 {
                            let cached = session
                                .prepare(black_box(context.runtime), black_box(&target))
                                .unwrap();
                            assert!(Rc::ptr_eq(&cached, &proof));
                            black_box(cached);
                        }
                        let elapsed = start.elapsed().as_nanos();
                        if trial >= 5 {
                            result.borrow_mut().push(elapsed);
                        }
                    }
                    Ok(Value::Int(42))
                },
            ),
        )
        .unwrap();
    let entry = owner.get_callable("entry").unwrap();
    assert_eq!(
        owner.invoke(entry, &[], &mut Vec::new()).unwrap(),
        Value::Int(42)
    );
    assert_eq!(shared.transfers.get(), 0);
    assert_eq!(shared.admitted_count.get(), 1);
    shared.restore(&mut owner);
    json!({"protocol":"native_cache_profile_v1","iterations":8192,
        "runtime_bytes":std::mem::size_of::<Runtime>(),"observations_ns":*observations.borrow()})
}
