//! Diagnostic batches, separate from the unchanged acceptance benchmark.
use super::*;
use std::{hint::black_box, time::Instant};

const ITERATIONS: usize = 8192;

fn operation(
    phase: &str,
    session: &Session,
    proof: &Proof,
    context: &mut InvocationContext<'_>,
    target: &Value,
) {
    match phase {
        "noop" => {
            black_box(&mut *context);
        }
        "owner" => session.owner(black_box(context)).unwrap(),
        "admission" => drop(black_box(session.root.shared.admit().unwrap())),
        "cache" => {
            black_box(session.prepare(black_box(context.runtime), black_box(target))).unwrap();
        }
        "guard" => assert!(black_box(proof).valid(black_box(context.runtime))),
        "frame" => {
            let mut frame =
                parent::loan::Frame::<true>::new(black_box(context.runtime), &session.root);
            frame.completed = true;
            black_box(&mut frame);
            drop(frame);
        }
        "metadata" => {
            let ticket = session.create(context, black_box(target.clone())).unwrap();
            // Model the bookkeeping of a completed borrowed call, without
            // timing its interpreter. No actor is constructed or skipped.
            session
                .validate(ticket)
                .unwrap()
                .status
                .set(Status::Completed);
            session.release(context, ticket).unwrap();
        }
        "direct" => {
            assert_eq!(
                context.invoke(black_box(target.clone()), &[]).unwrap(),
                Value::Int(42)
            );
        }
        "proof_invoke" => {
            assert_eq!(
                proof.invoke(context, &session.root, &[]).unwrap(),
                Value::Int(42)
            );
        }
        "guarded_invoke" => {
            assert!(proof.valid(context.runtime));
            assert_eq!(
                proof.invoke(context, &session.root, &[]).unwrap(),
                Value::Int(42)
            );
        }
        "full" => {
            let ticket = session.create(context, black_box(target.clone())).unwrap();
            match session.start(context, ticket, &[]).unwrap() {
                lifecycle::Event::Returned(result) => assert_eq!(result.unwrap(), Value::Int(42)),
                lifecycle::Event::Suspended(_) => panic!("non-suspending profile target"),
            }
            session.release(context, ticket).unwrap();
        }
        _ => panic!("unknown diagnostic phase"),
    }
}

#[test]
#[ignore = "manual optimized handle bookkeeping profile"]
fn measure() {
    if cfg!(debug_assertions) {
        panic!("optimized build required");
    }
    let phase = std::env::var("SCRIPTA_HANDLE_PHASE").unwrap();
    let seconds: u64 = std::env::var("SCRIPTA_HANDLE_SECONDS")
        .unwrap_or_else(|_| "0".into())
        .parse()
        .unwrap();
    assert!(seconds <= 60);
    let (mut owner, shared, root) = setup(
        "function task(){return 42;}function entry(){return Probe::profile();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let session = Session::new(&owner, root);
    let target = owner.get_callable("task").unwrap();
    let proof = session.prepare(&owner, &target).unwrap();
    let weak_session = Rc::downgrade(&session);
    let observations = Rc::new(RefCell::new(Vec::new()));
    let result = observations.clone();
    let phase_copy = phase.clone();
    owner
        .register(
            "Probe::profile",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Int),
                move |context, _| {
                    let session = weak_session.upgrade().unwrap();
                    for trial in 0..56 {
                        let start = Instant::now();
                        for _ in 0..ITERATIONS {
                            operation(&phase_copy, &session, &proof, context, &target);
                        }
                        let elapsed = start.elapsed().as_nanos();
                        if trial >= 5 {
                            result.borrow_mut().push(elapsed);
                        }
                    }
                    if seconds > 0 {
                        eprintln!("HANDLE_PROFILE_READY");
                        let start = Instant::now();
                        while start.elapsed().as_secs() < seconds {
                            for _ in 0..ITERATIONS {
                                operation(&phase_copy, &session, &proof, context, &target);
                            }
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
    assert_eq!(shared.admitted_count.get(), 1);
    assert_eq!(shared.transfers.get(), 0);
    assert_eq!(session.owned.get(), 0);
    assert_eq!(session.borrowed.get() > 0, phase == "full");
    shared.restore(&mut owner);
    let observations = observations.borrow();
    assert_eq!(observations.len(), 51);
    println!(
        "HANDLE_PROFILE {{\"protocol\":\"handle_profile_v1\",\"phase\":\"{phase}\",\"iterations\":{ITERATIONS},\"observations_ns\":{observations:?},\"transfers\":0,\"admitted\":1}}"
    );
}
