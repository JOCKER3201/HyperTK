// HyperTK, no upstream counterpart: tests of the reactive core against
// QML's documented property semantics (Qt documentation "Property
// Binding": bindings re-evaluate when a dependency changes, an assignment
// removes the binding; glitch-free, lazy evaluation is this module's own
// contract).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::*;

fn counter() -> Rc<Cell<u32>> {
    Rc::new(Cell::new(0))
}

#[test]
fn binding_evaluates_lazily_when_read_after_a_change() {
    let a = Prop::new(1);
    let evaluations = counter();
    let b = {
        let (a, evaluations) = (a.clone(), evaluations.clone());
        Prop::bound(move || {
            evaluations.set(evaluations.get() + 1);
            a.get() * 2
        })
    };
    assert_eq!(evaluations.get(), 0, "a binding is evaluated on first read");
    assert_eq!(b.get(), 2);
    assert_eq!(evaluations.get(), 1);
    assert_eq!(b.get(), 2);
    assert_eq!(
        evaluations.get(),
        1,
        "a clean binding is not evaluated again"
    );
    a.set(5);
    a.set(6);
    assert_eq!(
        evaluations.get(),
        1,
        "an unobserved binding waits for a read"
    );
    assert_eq!(b.get(), 12);
    assert_eq!(evaluations.get(), 2);
}

#[test]
fn diamond_runs_the_handler_once_with_consistent_inputs() {
    let a = Prop::new(1);
    let b = {
        let a = a.clone();
        Prop::bound(move || a.get() * 2)
    };
    let c = {
        let a = a.clone();
        Prop::bound(move || a.get() + 10)
    };
    let d_evaluations = counter();
    let d = {
        let (b, c, n) = (b.clone(), c.clone(), d_evaluations.clone());
        Prop::bound(move || {
            n.set(n.get() + 1);
            (b.get(), c.get())
        })
    };
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _sub = {
        let seen = seen.clone();
        d.on_change(move |value| seen.borrow_mut().push(*value))
    };
    assert_eq!(d_evaluations.get(), 1);
    a.set(2);
    assert_eq!(*seen.borrow(), vec![(4, 12)]);
    assert_eq!(d_evaluations.get(), 2);
    a.set(3);
    assert_eq!(*seen.borrow(), vec![(4, 12), (6, 13)]);
    assert_eq!(d_evaluations.get(), 3);
    for (b, c) in seen.borrow().iter() {
        assert_eq!(b / 2, c - 10, "b and c come from the same a");
    }
}

#[test]
fn equal_results_cut_off_propagation() {
    let a = Prop::new(1);
    let parity = {
        let a = a.clone();
        Prop::bound(move || a.get() % 2)
    };
    let evaluations = counter();
    let label = {
        let (parity, n) = (parity.clone(), evaluations.clone());
        Prop::bound(move || {
            n.set(n.get() + 1);
            if parity.get() == 0 { "even" } else { "odd" }
        })
    };
    let changes = counter();
    let _sub = {
        let changes = changes.clone();
        label.on_change(move |_| changes.set(changes.get() + 1))
    };
    assert_eq!(evaluations.get(), 1);
    a.set(3);
    assert_eq!(
        evaluations.get(),
        1,
        "parity stayed 1: label is not re-evaluated"
    );
    assert_eq!(changes.get(), 0);
    a.set(4);
    assert_eq!(evaluations.get(), 2);
    assert_eq!(changes.get(), 1);
    assert_eq!(label.get(), "even");
}

#[test]
fn assignment_removes_the_binding() {
    // Qt documentation, "Property Binding": assigning a static value from
    // JavaScript removes the binding.
    let a = Prop::new(1);
    let b = {
        let a = a.clone();
        Prop::bound(move || a.get() + 1)
    };
    assert_eq!(b.get(), 2);
    assert!(b.is_bound());
    b.set(7);
    assert!(!b.is_bound());
    a.set(9);
    assert_eq!(b.get(), 7);
    // A new binding takes over again.
    let a2 = a.clone();
    b.bind(move || a2.get() * 10);
    assert_eq!(b.get(), 90);
    b.unbind();
    a.set(1);
    assert_eq!(b.get(), 90, "unbind keeps the current value");
}

#[test]
fn dynamic_dependencies_follow_the_last_evaluation() {
    let flag = Prop::new(true);
    let x = Prop::new(1);
    let y = Prop::new(100);
    let evaluations = counter();
    let d = {
        let (flag, x, y, n) = (flag.clone(), x.clone(), y.clone(), evaluations.clone());
        Prop::bound(move || {
            n.set(n.get() + 1);
            if flag.get() { x.get() } else { y.get() }
        })
    };
    let _sub = d.on_change(|_| {});
    assert_eq!(evaluations.get(), 1);
    y.set(101);
    assert_eq!(
        evaluations.get(),
        1,
        "y is not a dependency while flag is true"
    );
    flag.set(false);
    assert_eq!(evaluations.get(), 2);
    assert_eq!(d.get(), 101);
    x.set(2);
    assert_eq!(evaluations.get(), 2, "x stopped being a dependency");
    y.set(102);
    assert_eq!(evaluations.get(), 3);
    assert_eq!(d.get(), 102);
}

#[test]
fn batch_defers_handlers_and_settle_orders_by_height() {
    let p0 = Prop::new(0);
    let q = Prop::new(0);
    let p1 = {
        let p0 = p0.clone();
        Prop::bound(move || p0.get() + 1)
    };
    let p2 = {
        let p1 = p1.clone();
        Prop::bound(move || p1.get() + 1)
    };
    let order = Rc::new(RefCell::new(Vec::new()));
    let log = |name: &'static str| {
        let order = order.clone();
        move |_: &i32| order.borrow_mut().push(name)
    };
    // Subscribed in reverse so that subscription order cannot explain it.
    let _s2 = p2.on_change(log("p2"));
    let _s1 = p1.on_change(log("p1"));
    let _sq = q.on_change(log("q"));
    let _s0 = p0.on_change(log("p0"));
    batch(|| {
        p0.set(10);
        q.set(5);
        assert!(
            order.borrow().is_empty(),
            "handlers wait for the batch's end"
        );
        assert_eq!(p2.get(), 12, "reads inside the batch are consistent");
    });
    assert_eq!(*order.borrow(), vec!["p0", "q", "p1", "p2"]);
}

#[test]
fn set_outside_a_batch_runs_handlers_before_returning() {
    let a = Prop::new(0);
    let seen = Rc::new(Cell::new(0));
    let _sub = {
        let seen = seen.clone();
        a.on_change(move |v| seen.set(*v))
    };
    a.set(3);
    assert_eq!(seen.get(), 3);
    assert!(!in_batch());
    batch(|| assert!(in_batch()));
}

#[test]
fn handler_runs_once_per_round_with_the_final_value() {
    let a = Prop::new(0);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _sub = {
        let seen = seen.clone();
        a.on_change(move |v| seen.borrow_mut().push(*v))
    };
    batch(|| {
        a.set(1);
        a.set(2);
        a.set(3);
    });
    assert_eq!(*seen.borrow(), vec![3]);
}

#[test]
fn self_dependent_binding_keeps_its_old_value() {
    let a = Prop::new(1);
    let b = Prop::new(0);
    let weak = b.downgrade();
    let a2 = a.clone();
    b.bind(move || weak.upgrade().map_or(0, |b| b.get()) + a2.get());
    // The self-read gets the value before the evaluation (0).
    assert_eq!(b.get(), 1);
    a.set(5);
    // Re-evaluated because of a; the self-read gets the old value again.
    assert_eq!(b.get(), 6);
}

#[test]
fn mutual_handler_writes_stop_after_the_round_limit() {
    let a = Prop::new(0);
    let b = Prop::new(0);
    let calls = counter();
    let _sa = {
        let (b, calls) = (b.clone(), calls.clone());
        a.on_change(move |v| {
            calls.set(calls.get() + 1);
            b.set(v + 1);
        })
    };
    let _sb = {
        let (a, calls) = (a.clone(), calls.clone());
        b.on_change(move |v| {
            calls.set(calls.get() + 1);
            a.set(v + 1);
        })
    };
    a.set(1);
    // One handler per round; the 101st round is dropped with the
    // "binding loop" error.
    assert_eq!(calls.get(), MAX_SETTLE_ROUNDS);
    // The runtime is usable afterwards.
    let c = Prop::new(0);
    let seen = counter();
    let _sc = {
        let seen = seen.clone();
        c.on_change(move |_| seen.set(seen.get() + 1))
    };
    c.set(1);
    assert_eq!(seen.get(), 1);
}

#[test]
fn weak_prop_upgrade_after_drop_is_none() {
    let prop = Prop::new(String::from("x"));
    let weak = prop.downgrade();
    assert!(weak.upgrade().is_some());
    drop(prop);
    assert!(weak.upgrade().is_none());
}

#[test]
fn scope_cancels_in_reverse_order() {
    let order = Rc::new(RefCell::new(Vec::new()));
    {
        let scope = Scope::new();
        for i in 1..=3 {
            let order = order.clone();
            scope.on_drop(move || order.borrow_mut().push(i));
        }
        assert_eq!(scope.len(), 3);
    }
    assert_eq!(*order.borrow(), vec![3, 2, 1]);

    let scope = Scope::new();
    let a = Prop::new(0);
    let seen = counter();
    {
        let seen = seen.clone();
        scope.on_change(&a, move |_| seen.set(seen.get() + 1));
    }
    a.set(1);
    scope.clear();
    assert!(scope.is_empty());
    a.set(2);
    assert_eq!(seen.get(), 1, "cleared handlers do not run");
}

#[test]
fn signal_nested_emission_and_connection_changes() {
    let signal: Signal<u32> = Signal::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    let late: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let second: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let _first = {
        let (signal2, log, late, second) =
            (signal.clone(), log.clone(), late.clone(), second.clone());
        signal.connect(move |&depth| {
            log.borrow_mut().push(("first", depth));
            if depth == 0 {
                // Connected during the emission: not called by it.
                let log2 = log.clone();
                *late.borrow_mut() = Some(signal2.connect(move |&d| {
                    log2.borrow_mut().push(("late", d));
                }));
                // Nested emission.
                signal2.emit(1);
                // Disconnected during the emission: not called after it.
                second.borrow_mut().take();
            }
        })
    };
    *second.borrow_mut() = Some({
        let log = log.clone();
        signal.connect(move |&d| log.borrow_mut().push(("second", d)))
    });
    signal.emit(0);
    assert_eq!(
        *log.borrow(),
        vec![("first", 0), ("first", 1), ("second", 1), ("late", 1)],
        "the nested emission calls everything connected then; the outer one skips the late and the disconnected handler"
    );
    log.borrow_mut().clear();
    signal.emit(2);
    assert_eq!(*log.borrow(), vec![("first", 2), ("late", 2)]);
    assert_eq!(signal.handler_count(), 2);
}

#[test]
fn effect_runs_once_per_batch() {
    let a = Prop::new(1);
    let b = Prop::new(2);
    let runs = counter();
    let sums = Rc::new(RefCell::new(Vec::new()));
    let effect = {
        let (a, b, runs, sums) = (a.clone(), b.clone(), runs.clone(), sums.clone());
        effect(move || {
            runs.set(runs.get() + 1);
            sums.borrow_mut().push(a.get() + b.get());
        })
    };
    assert_eq!(runs.get(), 1, "an effect runs at once");
    batch(|| {
        a.set(10);
        b.set(20);
    });
    assert_eq!(runs.get(), 2);
    assert_eq!(*sums.borrow(), vec![3, 30]);
    drop(effect);
    a.set(0);
    assert_eq!(runs.get(), 2, "a dropped effect stops");
}

#[test]
fn memo_and_untracked_reads() {
    let a = Prop::new(2);
    let squared = {
        let a = a.clone();
        Memo::new(move || a.get() * a.get())
    };
    let evaluations = counter();
    let reader = {
        let (a, squared, n) = (a.clone(), squared.clone(), evaluations.clone());
        Prop::bound(move || {
            n.set(n.get() + 1);
            squared.get() + untracked(|| a.get())
        })
    };
    assert_eq!(reader.get(), 6);
    a.set(3);
    assert_eq!(reader.get(), 12, "the memo's change re-evaluates it");
    assert_eq!(evaluations.get(), 2);
    assert_eq!(squared.get_untracked(), 9);
}

#[test]
fn handlers_may_write_props_in_the_next_round() {
    let a = Prop::new(0);
    let doubled = Prop::new(0);
    let _sub = {
        let doubled = doubled.clone();
        a.on_change(move |v| doubled.set(v * 2))
    };
    let seen = Rc::new(Cell::new(0));
    let _sub2 = {
        let seen = seen.clone();
        doubled.on_change(move |v| seen.set(*v))
    };
    a.set(21);
    assert_eq!(doubled.get(), 42);
    assert_eq!(seen.get(), 42);
}

#[test]
fn update_mutates_in_place() {
    let list = Prop::new(vec![1, 2]);
    let changes = counter();
    let _sub = {
        let changes = changes.clone();
        list.on_change(move |_| changes.set(changes.get() + 1))
    };
    list.update(|l| l.push(3));
    assert_eq!(list.get(), vec![1, 2, 3]);
    list.update(|_| {});
    assert_eq!(changes.get(), 1, "an equal result is no change");
}
