//! Diagnostic lifecycle batches; never an execution acceptance measurement.
use super::*;
use serde_json::json;
use std::{hint::black_box, time::Instant};

const PHASES: &[&str] = &[
    "noop",
    "owner",
    "validate",
    "owner_validate",
    "checkout",
    "output_check",
    "current",
    "inline_frame",
    "cache",
    "guard",
    "direct",
    "proof_invoke",
    "guarded_invoke",
    "metadata",
    "new_close",
    "full",
];

fn operation(
    phase: &str,
    session: &Session,
    proof: &Proof,
    context: &mut InvocationContext<'_>,
    target: &Value,
    ticket: Option<Ticket>,
) {
    match phase {
        "noop" => {
            black_box(&mut *context);
        }
        "owner" => session.owner(black_box(context)).unwrap(),
        "validate" => {
            black_box(session.validate(black_box(ticket.unwrap())).unwrap());
        }
        "owner_validate" => {
            session.owner(black_box(context)).unwrap();
            black_box(session.validate(black_box(ticket.unwrap())).unwrap());
        }
        "checkout" => {
            drop(black_box(
                session.checkout(ticket.unwrap(), Status::New).unwrap(),
            ));
        }
        "output_check" => context.output.check().unwrap(),
        "current" => {
            drop(black_box(Current::new(&session.current, ticket.unwrap())));
        }
        "inline_frame" => {
            let mut frame = parent::loan::Frame::<false>::new(context.runtime, &session.root);
            frame.completed = true;
            black_box(&mut frame);
            drop(frame);
        }
        "cache" => {
            black_box(session.prepare(context.runtime, target).unwrap());
        }
        "guard" => assert!(proof.valid(black_box(context.runtime))),
        "direct" => assert_eq!(context.invoke(target.clone(), &[]).unwrap(), Value::Int(42)),
        "proof_invoke" | "guarded_invoke" => {
            if phase == "guarded_invoke" {
                assert!(proof.valid(context.runtime));
            }
            assert_eq!(
                proof.invoke(context, &session.root, &[]).unwrap(),
                Value::Int(42)
            );
        }
        "metadata" | "new_close" | "full" => {
            let ticket = session.create(context, target.clone()).unwrap();
            if phase == "metadata" {
                // Synthetic completed metadata; no actor or invocation is skipped.
                session
                    .validate(ticket)
                    .unwrap()
                    .status
                    .set(Status::Completed);
            } else if phase == "full" {
                match session.start(context, ticket, &[]).unwrap() {
                    lifecycle::Event::Returned(result) => {
                        assert_eq!(result.unwrap(), Value::Int(42))
                    }
                    lifecycle::Event::Suspended(_) => panic!("non-suspending target"),
                }
            }
            session.release(context, ticket).unwrap();
        }
        _ => panic!("unknown lifecycle profile phase"),
    }
}

pub(in super::super::super) fn measure(phase: &str, smoke: bool) -> serde_json::Value {
    assert!(PHASES.contains(&phase));
    let (mut owner, shared, root) = setup(
        "function task(){return 42;}function entry(){return Probe::lifecycleProfile();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let session = Session::new(&owner, root);
    let target = owner.get_callable("task").unwrap();
    let proof = session.prepare(&owner, &target).unwrap();
    let weak = Rc::downgrade(&session);
    let observations = Rc::new(RefCell::new(Vec::new()));
    let result = observations.clone();
    let phase_copy = phase.to_owned();
    let iterations = if smoke { 4 } else { 8192 };
    let trials = if smoke { 1 } else { 56 };
    owner
        .register(
            "Probe::lifecycleProfile",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Int),
                move |context, _| {
                    let session = weak.upgrade().unwrap();
                    let held = matches!(
                        phase_copy.as_str(),
                        "validate" | "owner_validate" | "checkout" | "current"
                    )
                    .then(|| session.create(context, target.clone()).unwrap());
                    for trial in 0..trials {
                        let start = Instant::now();
                        for _ in 0..iterations {
                            operation(
                                black_box(&phase_copy),
                                &session,
                                &proof,
                                context,
                                black_box(&target),
                                held,
                            );
                        }
                        let elapsed = start.elapsed().as_nanos();
                        if !smoke && trial >= 5 {
                            result.borrow_mut().push(elapsed);
                        }
                        assert!(session.current.get().is_none());
                        if let Some(ticket) = held {
                            assert_eq!(session.status(ticket).unwrap(), Status::New);
                        }
                    }
                    if let Some(ticket) = held {
                        session.release(context, ticket).unwrap();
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
    assert_eq!(session.owned.get(), 0);
    assert_eq!(
        session.borrowed.get(),
        if phase == "full" {
            iterations * trials
        } else {
            0
        }
    );
    assert!(
        session
            .slots
            .iter()
            .all(|slot| slot.status.get() == Status::Closed)
    );
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
    shared.restore(&mut owner);
    json!({"protocol":"native_lifecycle_profile_v1", "phase":phase,
        "iterations":iterations, "runtime_bytes":std::mem::size_of::<Runtime>(),
        "observations_ns":*observations.borrow(), "transfers":0, "admitted":1,
        "borrowed":session.borrowed.get(), "owned":0})
}

pub(in super::super::super) fn smoke() {
    for phase in PHASES {
        measure(phase, true);
    }
}
