use super::*;

#[test]
fn proof_rejects_an_identical_callable_from_a_different_world() {
    let source = "function work(){return 42;}";
    let (owner, _, _) = setup(source, RuntimeOptions::default(), 2, true);
    let (other, _, _) = setup(source, RuntimeOptions::default(), 2, true);
    let target = owner.get_callable("work").unwrap();
    let proof = Proof::prepare(&owner, &target).unwrap();
    assert!(proof.valid(&owner));
    assert!(!proof.valid(&other));
    assert!(Proof::prepare(&other, &target).is_none());
    assert!(Proof::prepare(&owner, &other.get_callable("work").unwrap()).is_none());
}

#[test]
fn proof_defaults_to_owned_for_callbacks_dynamic_calls_properties_and_defaults() {
    let (mut owner, _, _) = setup("", RuntimeOptions::default(), 2, true);
    owner
        .register(
            "Plain::emit",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                Ok(Value::Null)
            }),
        )
        .unwrap();
    owner.execute_source("function pure($n=1){for($i=0;$i<3;$i+=1){$n+=$i;}echo 'x';return $n;}function plain(){Plain::emit();return 42;}function reentrant(){return Probe::suspend(1);}function defaults($n=Probe::suspend(1)){return 42;}function dynamic($f){return $f();}function property($o){return $o->n;}function construct(){return new Error('x');}function shadow(){const emit=7;return Plain::emit();}",&mut Vec::new()).unwrap();
    for name in ["pure", "plain"] {
        assert!(
            Proof::prepare(&owner, &owner.get_callable(name).unwrap()).is_some(),
            "{name}"
        );
    }
    for name in [
        "reentrant",
        "defaults",
        "dynamic",
        "property",
        "construct",
        "shadow",
    ] {
        assert!(
            Proof::prepare(&owner, &owner.get_callable(name).unwrap()).is_none(),
            "{name}"
        );
    }
}

#[test]
fn retained_proof_detects_native_rebinding_before_execution() {
    let (mut owner, _, _) = setup("", RuntimeOptions::default(), 2, true);
    owner
        .register(
            "Plain::leaf",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(42))
            }),
        )
        .unwrap();
    owner
        .execute_source("function work(){return Plain::leaf();}", &mut Vec::new())
        .unwrap();
    let proof = Proof::prepare(&owner, &owner.get_callable("work").unwrap()).unwrap();
    assert!(proof.valid(&owner));
    owner
        .environments
        .scope_mut(0)
        .functions
        .remove("Plain::leaf");
    owner
        .register(
            "Plain::leaf",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Int),
                |context, _| context.invoke(context.runtime.get_callable("work").unwrap(), &[]),
            ),
        )
        .unwrap();
    assert!(!proof.valid(&owner));
    assert!(Proof::prepare(&owner, &owner.get_callable("work").unwrap()).is_none());
}
