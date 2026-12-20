use std::time::Duration;
use wfdiag_process_core::*;
fn item(pid: u32, parent: u32, created: i64) -> Sample {
    Sample {
        key: Key { pid, created },
        parent,
        name: Name::new(&format!("app-{pid}.exe")),
        working_set: 1024,
        private_set: Some(600),
        ..Sample::default()
    }
}
fn batch(samples: Vec<Sample>) -> Inventory {
    let mut current = Inventory::default();
    current
        .rebuild(
            &mut Capture {
                samples,
                processors: 4,
                memory: 4096,
                monotonic: Duration::from_millis(500),
                ..Default::default()
            },
            &Inventory::default(),
            false,
        )
        .unwrap();
    current
}
#[test]
fn whole_machine_cpu_io_deltas_use_elapsed_time_and_prime_per_lifetime() {
    let a = batch(vec![item(1, 0, 1), item(2, 0, 2)]);
    assert_eq!(a.rows[0].cpu, None);
    let mut b = Inventory::default();
    let mut row = item(1, 0, 1);
    row.cpu_ticks = 5_000_000;
    row.read = 10;
    let mut capture = Capture {
        samples: vec![row.clone(), item(2, 1, 7)],
        processors: 4,
        memory: 4096,
        monotonic: Duration::from_secs(1),
        ..Default::default()
    };
    b.rebuild(&mut capture, &a, false).unwrap();
    assert_eq!(b.rows[0].cpu, Some(25.0));
    assert_eq!(b.rows[0].read_rate, Some(20));
    assert_eq!(b.rows[0].write_rate, Some(0));
    assert_eq!(b.rows[1].read_rate, None);
    assert_eq!(b.rows[1].cpu, None);
    assert_eq!(b.rows[0].memory, Some(25.0));
    let mut c = Inventory::default();
    capture.monotonic = Duration::from_secs(2);
    capture.samples = vec![item(1, 0, 1)];
    c.rebuild(&mut capture, &b, false).unwrap();
    assert_eq!(c.rows[0].read_rate, None);
    assert_eq!(c.rows[0].cpu, None);
    capture.samples = vec![row.clone()];
    c.rebuild(&mut capture, &b, true).unwrap();
    assert_eq!(c.rows[0].cpu, None);
    capture.processors = 8;
    capture.samples = vec![row];
    c.rebuild(&mut capture, &b, false).unwrap();
    assert_eq!(c.rows[0].cpu, None);
    assert!(c.rebuild(&mut capture, &b, false).is_err());
    capture.samples = vec![item(1, 0, 1), item(1, 0, 1)];
    assert!(c.rebuild(&mut capture, &b, false).is_err());
}
#[test]
fn states_require_complete_thread_observations() {
    for (threads, expected) in [
        (vec![], State::Exiting),
        (vec![(5, 5), (5, 5)], State::Suspended),
        (vec![(5, 5), (5, 11)], State::Waiting),
        (vec![(5, 9), (5, 1)], State::IoWait),
        (vec![(5, 9), (2, 0)], State::Running),
        (vec![(124, 7)], State::Unknown),
        // A thread that has ended but is still referenced, or one not yet
        // started, does not stop a suspended process from reading suspended.
        (vec![(5, 5), (4, 0)], State::Suspended),
        (vec![(5, 12), (0, 0)], State::Suspended),
        (vec![(4, 0), (4, 0)], State::Exiting),
        (vec![(0, 0)], State::Unknown),
    ] {
        assert_eq!(
            State::threads(u32::try_from(threads.len()).unwrap(), threads),
            expected
        );
    }
    assert_eq!(State::threads(3, [(5, 5)]), State::Unknown);
}
#[test]
fn ordered_tree_handles_pid_reuse_cycles_orphans_and_lifetime_collapse() {
    let current = batch(vec![
        item(1, 2, 3),
        item(2, 1, 3),
        item(3, 4, 1),
        item(4, 0, 6),
        item(5, 1, 7),
        item(6, 5, 9),
        item(7, 99, 3),
    ]);
    assert_eq!(current.parent(2), None);
    assert_eq!(current.parent(0), None);
    let key = current.rows[0].sample.key;
    let mut set = Selection {
        follow: true,
        selected: Some(key),
        ..Selection::default()
    };
    set.toggle(key);
    set.branch(key, true);
    let mut q = Query {
        mode: Mode::Tree,
        sort: Column::Pid,
        descending: false,
        collapsed: set.collapsed.clone(),
        ..Query::default()
    };
    let mut out = Projection::default();
    let mut p = Projector::default();
    p.project(&current, &q, &mut out);
    assert_eq!(out.entries.len(), 5);
    assert_eq!(
        current
            .descendants(&[key, current.rows[4].sample.key])
            .iter()
            .map(|k| k.pid)
            .collect::<Vec<_>>(),
        [6, 5, 1]
    );
    q.text = "app-6".into();
    p.project(&current, &q, &mut out);
    assert_eq!(out.matches, 1);
    assert_eq!(
        out.entries.iter().map(|e| e.depth).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(out.keys(&current).count(), 1);
    set.reconcile(&batch(vec![item(1, 0, 4)]));
    assert!(
        set.selected.is_none() && !set.follow && set.tagged.is_empty() && set.collapsed.is_empty()
    );
}
#[test]
fn deep_tree_includes_each_node_once_without_a_recursion_limit() {
    let d = batch((1..=10_000).map(|i| item(i, i - 1, i.into())).collect());
    let mut out = Projection::default();
    Projector::default().project(
        &d,
        &Query {
            mode: Mode::Tree,
            ..Default::default()
        },
        &mut out,
    );
    assert_eq!(out.entries.len(), 10000);
    assert_eq!(out.entries.last().unwrap().depth, 9999);
}
#[test]
fn missing_sort_values_follow_real_zeroes_in_both_directions() {
    let mut data = batch(vec![item(3, 0, 1), item(2, 0, 1), item(1, 0, 1)]);
    data.rows[1].facts.adapters.gpu = Some(0.);
    data.rows[2].facts.adapters.gpu = Some(7.);
    let mut q = Query {
        sort: Column::Gpu,
        ..Default::default()
    };
    let mut p = Projector::default();
    let mut out = Projection::default();
    for (desc, expected) in [(true, [1, 2, 3]), (false, [2, 1, 3])] {
        q.descending = desc;
        p.project(&data, &q, &mut out);
        assert_eq!(out.keys(&data).map(|k| k.pid).collect::<Vec<_>>(), expected);
    }
}
#[test]
fn columns_are_bounded_and_independent() {
    let mut prefs = Preferences::default();
    prefs.current_mut().edit(Column::Gpu, Edit::Show(true));
    prefs
        .current_mut()
        .edit(Column::Gpu, Edit::Resize(u16::MAX));
    prefs.current_mut().edit(Column::Gpu, Edit::Earlier);
    prefs.current_mut().sort_by(Column::Gpu);
    let loaded: Preferences =
        serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
    assert_eq!(loaded, prefs);
    assert_eq!(loaded.io, Layout::for_mode(Mode::Io));
    assert_eq!(
        loaded.list.columns[loaded.list.position(Column::Gpu).unwrap()].width,
        640
    );
    for c in Column::ALL {
        prefs.current_mut().edit(*c, Edit::Show(false));
    }
    assert_eq!(prefs.current().columns[0].column, Column::Name);
}
#[test]
fn stable_numerical_row_tokens_are_not_reused_when_the_pid_is_recycled() {
    fn published(before: &Inventory, second: i64, first_mem: u64) -> Frame {
        let mut data = Inventory::default();
        let mut first = item(10, 0, 50);
        first.working_set = first_mem;
        let mut capture = Capture {
            samples: vec![first, item(11, 0, second)],
            ..Capture::default()
        };
        data.rebuild(&mut capture, before, false).unwrap();
        let mut list = Projection::default();
        Projector::default().project(
            &data,
            &Query {
                sort: Column::Memory,
                ..Query::default()
            },
            &mut list,
        );
        Frame {
            data: data.into(),
            list: list.into(),
            ..Frame::default()
        }
    }
    let initial = published(&Inventory::default(), 60, 1);
    let same = published(&initial.data, 60, 10);
    let reordered = published(&same.data, 60, 10000);
    let reused = published(&same.data, 61, 10);
    assert!(same.same_order(&initial));
    assert!(!reordered.same_order(&same));
    assert!(!reused.same_order(&same));
    assert_eq!(reordered.data.rows[0].token, initial.data.rows[0].token);
    assert_ne!(reused.data.rows[1].token, initial.data.rows[1].token);
}
#[test]
fn virtual_viewport_includes_the_buffer_and_tracks_the_selection_at_both_edges() {
    let visible = Viewport::at(90.0 * 38., 380., 38.);
    assert_eq!(visible.buffered(), 82..108);
    assert_eq!(visible.ensure(89), 89);
    assert_eq!(visible.ensure(99), 90);
    assert_eq!(visible.ensure(100), 91);
    assert_eq!(Viewport::at(200., 0., f64::NAN), Viewport::default());
    assert_eq!(Viewport::at(-1., 1.0e12, 38.).buffered(), 0..232);
}

#[test]
fn keyboard_steps_and_bulk_tags_skip_filtered_ancestors_and_unknown_lifetimes() {
    let data = batch(vec![
        item(11, 0, 11),
        item(12, 11, 12),
        item(13, 11, 13),
        item(14, 0, 0),
    ]);
    let q = Query {
        mode: Mode::Tree,
        text: "app-1[234]".into(),
        regex: true,
        sort: Column::Pid,
        descending: false,
        ..Query::default()
    };
    let mut list = Projection::default();
    Projector::default().project(&data, &q, &mut list);
    let first = data.rows[1].sample.key;
    let second = data.rows[2].sample.key;
    assert_eq!(list.entries.len(), 4);
    assert!(list.entries[0].context);
    assert_eq!(list.step(&data, None, true), Some(first));
    assert_eq!(list.step(&data, None, false), Some(second));
    assert_eq!(list.step(&data, Some(second), true), Some(first));
    assert_eq!(list.step(&data, Some(first), false), Some(second));
    let mut selected = Selection::default();
    selected.tag_rows(&list, &data, None);
    let displayed = selected.tagged.clone();
    assert_eq!(displayed.len(), 2);
    selected.tag_rows(&list, &data, Some(second));
    assert!(!selected.tagged.contains(&second));
    assert!(displayed.contains(&second));
    assert!(selected.tagged.contains(&first));
    assert_eq!(Projection::default().step(&data, None, false), None);
}
#[test]
fn bars_distinguish_share_of_capacity_from_a_measured_maximum() {
    let mut data = batch(vec![item(10, 0, 1), item(12, 0, 2)]);
    data.rows[0].sample.threads = 10;
    data.rows[1].sample.threads = 25;
    data.rows[0].facts.adapters.gpu_bytes = Some(20);
    data.rows[1].facts.adapters.gpu_bytes = Some(80);
    data.rows[0].sample.cpu_ticks = 1;
    data.rows[1].sample.cpu_ticks = 4;
    data.rows[0].read_rate = Some(0);
    data.rows[0].write_rate = Some(0);
    data.rows[1].read_rate = Some(10);
    data.rows[1].write_rate = Some(30);
    let scale = Scale::from_inventory(&data);
    let part = |col| data.rows[0].fraction(col, &scale);
    assert_eq!(part(Column::Cpu), None);
    assert_eq!(part(Column::Threads), Some(40.));
    assert_eq!(part(Column::Time), Some(25.));
    assert_eq!(part(Column::GpuMemory), Some(25.));
    assert_eq!(part(Column::NpuMemory), None);
    assert_eq!(part(Column::Memory), Some(25.));
    assert_eq!(part(Column::IoRate), Some(0.));
    assert_eq!(data.rows[1].fraction(Column::WriteRate, &scale), Some(75.));
    assert!(Scale::description(Column::Memory).contains("physical"));
    assert!(Scale::description(Column::GpuMemory).contains("measured"));
}
#[test]
fn every_column_keeps_pid_ties_stable_and_places_unavailable_text_last() {
    let data = |ids: [u32; 4]| {
        let mut rows = batch(ids.into_iter().map(|id| item(id, 0, 9)).collect());
        for row in &mut rows.rows {
            let id = row.sample.key.pid;
            row.sample.name = Name::new(match id {
                1 => "Écho.exe",
                2 => "écho.exe",
                3 => "alpha.exe",
                _ => "beta.exe",
            });
            if id != 4 {
                row.facts.owner = Some(Name::new(if id == 3 { "zoe" } else { "ANA" }));
                row.facts.arch = Some(if id == 3 { "x86" } else { "ARM64" });
                row.facts.adapters.gpu = Some(if id == 3 { 3. } else { 0. });
            }
        }
        rows
    };
    let current = data([4, 3, 2, 1]);
    let reordered = data([2, 3, 1, 4]);
    let mut order = Projector::default();
    let mut out = Projection::default();
    for &sort in Column::ALL {
        for descending in [false, true] {
            let q = Query {
                sort,
                descending,
                ..Default::default()
            };
            let mut project = |data: &Inventory| {
                order.project(data, &q, &mut out);
                out.keys(data).map(|k| k.pid).collect::<Vec<_>>()
            };
            let ids = project(&current);
            assert_eq!(ids, project(&reordered), "{sort:?} {descending}");
            let expected = match sort {
                Column::Name if descending => [1, 2, 4, 3],
                Column::Name => [3, 4, 1, 2],
                Column::User | Column::Architecture | Column::Gpu if descending => [3, 1, 2, 4],
                Column::Pid if descending => [4, 3, 2, 1],
                _ => [1, 2, 3, 4],
            };
            assert_eq!(ids, expected, "{sort:?} {descending}");
        }
    }
}
#[test]
fn list_defaults_and_minimum_width_leave_custom_columns_alone() {
    let mut columns = Layout::for_mode(Mode::List);
    assert_eq!(
        columns
            .columns
            .iter()
            .map(|slot| slot.column)
            .collect::<Vec<_>>(),
        [Column::Name, Column::Cpu, Column::Memory, Column::Status]
    );
    let simple = columns.fitted(618.);
    assert!(simple.iter().map(|s| s.width).sum::<u16>() + 80 <= 618);
    columns.edit(Column::Name, Edit::Resize(312));
    assert_eq!(columns.fitted(580.), columns.columns);
    columns.edit(Column::Pid, Edit::Show(true));
    assert_eq!(columns.fitted(500.), columns.columns);
    assert_eq!(Column::ALL.len(), 30);
}
#[test]
fn toolbar_wraps_at_high_text_scale_and_filters_survive_a_view_change() {
    for (width, scale) in [
        (720., 1.),
        (720., 2.),
        (960., 1.5),
        (1366., 1.),
        (1440., 2.),
    ] {
        let room = (width - 132.) / scale - 18.;
        let bar = Toolbar::fit(room);
        assert!(bar.search > 0. && bar.search <= room);
        assert!(bar.stacked || bar.search + 299. <= room);
        assert!(bar.columns == 2 || room >= 296.);
    }
    let mut query = Query {
        state: Some(State::Running),
        text: "example".into(),
        ..Query::default()
    };
    let mut open = None;
    Tools::Filters.toggle(&mut open, &mut query);
    assert!(query.required().has(Need::OWNER));
    Tools::View.toggle(&mut open, &mut query);
    assert_eq!(open, Some(Tools::View));
    assert!(!query.required().has(Need::OWNER));
    assert_eq!(query.state, Some(State::Running));
    assert_eq!(query.text, "example");
    query.owner = Some("Owner".to_string());
    Tools::View.toggle(&mut open, &mut query);
    assert!(open.is_none());
    assert!(query.required().has(Need::OWNER));
}
