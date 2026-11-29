//! Chromium 142's least-squares touch velocity tracker, ported from
//! `ui/events/velocity_tracker` at `142.0.7444.235`.

use std::time::Duration;

pub(crate) const MAX_POINTERS: usize = 16;
pub(crate) const MAX_POINTER_ID: u32 = 31;

const HISTORY_SIZE: usize = 20;
const HORIZON_US: i64 = 100_000;
const ASSUME_POINTER_MOVE_STOPPED_US: i64 = 40_000;
const ASSUME_POINTER_UP_STOPPED_US: i64 = 80_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VelocityTrackerStrategy {
    Lsq2,
    Lsq2Restricted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PointerSample {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotionAction {
    Down,
    Up,
    Move,
    PointerDown { action_index: usize },
    PointerUp { action_index: usize },
    Cancel,
}

#[derive(Clone, Debug)]
pub(crate) struct MotionEvent<'a> {
    pub action: MotionAction,
    pub time: Duration,
    pub pointers: &'a [PointerSample],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Velocity {
    pub x: f32,
    pub y: f32,
}

pub(crate) struct VelocityTracker {
    last_event_time: i64,
    current_pointer_id_bits: BitSet32,
    active_pointer_id: i32,
    strategy: LeastSquares,
}

impl VelocityTracker {
    pub(crate) fn new(strategy: VelocityTrackerStrategy) -> Self {
        Self {
            last_event_time: 0,
            current_pointer_id_bits: BitSet32::default(),
            active_pointer_id: -1,
            strategy: LeastSquares::new(matches!(
                strategy,
                VelocityTrackerStrategy::Lsq2Restricted
            )),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.current_pointer_id_bits.clear();
        self.active_pointer_id = -1;
        self.strategy.clear();
    }

    pub(crate) fn add_event(&mut self, event: &MotionEvent<'_>) {
        match event.action {
            MotionAction::Down => self.clear(),
            MotionAction::PointerDown { action_index } => {
                if let Some(pointer) = event.pointers.get(action_index) {
                    self.clear_pointers(BitSet32::for_bit(pointer.id));
                }
            }
            MotionAction::Move => {}
            MotionAction::Up | MotionAction::PointerUp { .. } => {
                if micros(event.time) - self.last_event_time >= ASSUME_POINTER_UP_STOPPED_US {
                    self.strategy.clear();
                }
                return;
            }
            MotionAction::Cancel => return,
        }

        let mut id_bits = BitSet32::default();
        for pointer in event.pointers.iter().take(MAX_POINTERS) {
            id_bits.mark_bit(pointer.id);
        }
        let mut positions = [Position::default(); MAX_POINTERS];
        for pointer in event.pointers.iter().take(MAX_POINTERS) {
            let index = id_bits.index_of(pointer.id);
            positions[index] = Position {
                x: pointer.x,
                y: pointer.y,
            };
        }
        self.add_movement(micros(event.time), id_bits, positions);
    }

    pub(crate) fn active_pointer_id(&self) -> i32 {
        self.active_pointer_id
    }

    pub(crate) fn velocity(&self, id: u32) -> Velocity {
        let Some(estimator) = self.strategy.estimator(id) else {
            return Velocity::default();
        };
        if estimator.degree < 1 {
            return Velocity::default();
        }
        Velocity {
            x: estimator.xcoeff[1],
            y: estimator.ycoeff[1],
        }
    }

    fn clear_pointers(&mut self, id_bits: BitSet32) {
        self.current_pointer_id_bits.0 &= !id_bits.0;
        if self.active_pointer_id >= 0 && id_bits.has_bit(self.active_pointer_id as u32) {
            self.active_pointer_id = if self.current_pointer_id_bits.is_empty() {
                -1
            } else {
                self.current_pointer_id_bits.first_marked_bit() as i32
            };
        }
        self.strategy.clear_pointers(id_bits);
    }

    fn add_movement(
        &mut self,
        event_time: i64,
        mut id_bits: BitSet32,
        positions: [Position; MAX_POINTERS],
    ) {
        while id_bits.count() as usize > MAX_POINTERS {
            id_bits.clear_last_marked_bit();
        }
        if (self.current_pointer_id_bits.0 & id_bits.0) != 0
            && event_time - self.last_event_time >= ASSUME_POINTER_MOVE_STOPPED_US
        {
            self.strategy.clear();
        }
        self.last_event_time = event_time;
        self.current_pointer_id_bits = id_bits;
        if self.active_pointer_id < 0 || !id_bits.has_bit(self.active_pointer_id as u32) {
            self.active_pointer_id = if id_bits.is_empty() {
                -1
            } else {
                id_bits.first_marked_bit() as i32
            };
        }
        self.strategy.add_movement(event_time, id_bits, positions);
    }
}

pub(crate) struct VelocityTrackerState {
    tracker: VelocityTracker,
    calculated_id_bits: BitSet32,
    calculated_velocity: [Velocity; MAX_POINTERS],
}

impl VelocityTrackerState {
    pub(crate) fn new(strategy: VelocityTrackerStrategy) -> Self {
        Self {
            tracker: VelocityTracker::new(strategy),
            calculated_id_bits: BitSet32::default(),
            calculated_velocity: [Velocity::default(); MAX_POINTERS],
        }
    }

    pub(crate) fn clear(&mut self) {
        self.tracker.clear();
        self.calculated_id_bits.clear();
    }

    pub(crate) fn add_event(&mut self, event: &MotionEvent<'_>) {
        self.tracker.add_event(event);
    }

    pub(crate) fn compute_current_velocity(&mut self, units: i32, max_velocity: f32) {
        let mut id_bits = self.tracker.current_pointer_id_bits;
        self.calculated_id_bits = id_bits;
        let mut index = 0;
        while !id_bits.is_empty() {
            let id = id_bits.clear_first_marked_bit();
            let velocity = self.tracker.velocity(id);
            let vx = velocity.x * units as f32 / 1000.;
            let vy = velocity.y * units as f32 / 1000.;
            self.calculated_velocity[index] = Velocity {
                x: clamp_velocity(vx, max_velocity),
                y: clamp_velocity(vy, max_velocity),
            };
            index += 1;
        }
    }

    pub(crate) fn x_velocity(&self, id: i32) -> f32 {
        self.velocity(id).x
    }

    pub(crate) fn y_velocity(&self, id: i32) -> f32 {
        self.velocity(id).y
    }

    fn velocity(&self, id: i32) -> Velocity {
        let id = if id == -1 {
            self.tracker.active_pointer_id()
        } else {
            id
        };
        if id >= 0 && id <= MAX_POINTER_ID as i32 && self.calculated_id_bits.has_bit(id as u32) {
            self.calculated_velocity[self.calculated_id_bits.index_of(id as u32)]
        } else {
            Velocity::default()
        }
    }
}

fn clamp_velocity(velocity: f32, max_velocity: f32) -> f32 {
    if velocity > max_velocity {
        max_velocity
    } else if velocity < -max_velocity {
        -max_velocity
    } else {
        velocity
    }
}

#[derive(Clone, Copy, Default)]
struct BitSet32(u32);

impl BitSet32 {
    fn for_bit(n: u32) -> Self {
        let mut bits = Self::default();
        bits.mark_bit(n);
        bits
    }

    fn clear(&mut self) {
        self.0 = 0;
    }

    fn count(self) -> u32 {
        self.0.count_ones()
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn has_bit(self, n: u32) -> bool {
        n <= 31 && (self.0 & (0x8000_0000 >> n)) != 0
    }

    fn mark_bit(&mut self, n: u32) {
        if n <= 31 {
            self.0 |= 0x8000_0000 >> n;
        }
    }

    fn clear_bit(&mut self, n: u32) {
        if n <= 31 {
            self.0 &= !(0x8000_0000 >> n);
        }
    }

    fn first_marked_bit(self) -> u32 {
        self.0.leading_zeros()
    }

    fn last_marked_bit(self) -> u32 {
        31 - self.0.trailing_zeros()
    }

    fn clear_first_marked_bit(&mut self) -> u32 {
        let n = self.first_marked_bit();
        self.clear_bit(n);
        n
    }

    fn clear_last_marked_bit(&mut self) {
        let n = self.last_marked_bit();
        self.clear_bit(n);
    }

    fn index_of(self, n: u32) -> usize {
        (self.0 & !(u32::MAX >> n)).count_ones() as usize
    }
}

#[derive(Clone, Copy, Default)]
struct Position {
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Default)]
struct Movement {
    event_time: i64,
    id_bits: BitSet32,
    positions: [Position; MAX_POINTERS],
}

struct LeastSquares {
    restricted: bool,
    index: usize,
    movements: [Movement; HISTORY_SIZE],
}

impl LeastSquares {
    fn new(restricted: bool) -> Self {
        let mut this = Self {
            restricted,
            index: 0,
            movements: [Movement::default(); HISTORY_SIZE],
        };
        this.clear();
        this
    }

    fn clear(&mut self) {
        self.index = 0;
        self.movements[0].id_bits.clear();
    }

    fn clear_pointers(&mut self, id_bits: BitSet32) {
        self.movements[self.index].id_bits.0 &= !id_bits.0;
    }

    fn add_movement(
        &mut self,
        event_time: i64,
        id_bits: BitSet32,
        positions: [Position; MAX_POINTERS],
    ) {
        self.index += 1;
        if self.index == HISTORY_SIZE {
            self.index = 0;
        }
        self.movements[self.index] = Movement {
            event_time,
            id_bits,
            positions,
        };
    }

    fn estimator(&self, id: u32) -> Option<Estimator> {
        let mut estimator = Estimator::default();
        let mut x = [0.; HISTORY_SIZE];
        let mut y = [0.; HISTORY_SIZE];
        let mut time = [0.; HISTORY_SIZE];
        let mut m = 0;
        let mut index = self.index;
        let newest = self.movements[self.index];
        let mut first_position = None;

        loop {
            let movement = self.movements[index];
            if !movement.id_bits.has_bit(id) {
                break;
            }
            let position = movement.positions[movement.id_bits.index_of(id)];
            first_position = Some(position);
            let age = newest.event_time - movement.event_time;
            if age > HORIZON_US {
                break;
            }
            x[m] = position.x;
            y[m] = position.y;
            time[m] = -(age as f64 / 1_000_000.) as f32;
            index = if index == 0 { HISTORY_SIZE } else { index } - 1;
            m += 1;
            if m == HISTORY_SIZE {
                break;
            }
        }

        if m == 0 {
            return None;
        }
        let mut degree = 2usize;
        if degree > m - 1 {
            degree = m - 1;
        }
        if degree >= 1 {
            let n = degree + 1;
            if let (Some(_), Some(_)) = (
                solve_least_squares(&time, &x, m, n, &mut estimator.xcoeff),
                solve_least_squares(&time, &y, m, n, &mut estimator.ycoeff),
            ) {
                if self.restricted {
                    let first = first_position?;
                    let newest_position = newest.positions[newest.id_bits.index_of(id)];
                    let dx = newest_position.x - first.x;
                    let dy = newest_position.y - first.y;
                    if estimator.xcoeff[1] * dx + estimator.ycoeff[1] * dy < 0. {
                        return None;
                    }
                }
                estimator.degree = degree;
                return Some(estimator);
            }
        }
        estimator.xcoeff[0] = x[0];
        estimator.ycoeff[0] = y[0];
        Some(estimator)
    }
}

#[derive(Clone, Copy, Default)]
struct Estimator {
    xcoeff: [f32; 5],
    ycoeff: [f32; 5],
    degree: usize,
}

fn solve_least_squares(
    x: &[f32; HISTORY_SIZE],
    y: &[f32; HISTORY_SIZE],
    m: usize,
    n: usize,
    out_b: &mut [f32; 5],
) -> Option<f32> {
    let mut a = [[0.; HISTORY_SIZE]; 4];
    for h in 0..m {
        a[0][h] = 1.;
        for i in 1..n {
            a[i][h] = a[i - 1][h] * x[h];
        }
    }

    let mut q = [[0.; HISTORY_SIZE]; 4];
    let mut r = [[0.; 4]; 4];
    for j in 0..n {
        for h in 0..m {
            q[j][h] = a[j][h];
        }
        for i in 0..j {
            let qi = q[i];
            let dot = vector_dot(&q[j], &qi, m);
            for h in 0..m {
                q[j][h] -= dot * qi[h];
            }
        }
        let norm = vector_norm(&q[j], m);
        if norm < 0.000001 {
            return None;
        }
        let inverse_norm = 1. / norm;
        for value in q[j].iter_mut().take(m) {
            *value *= inverse_norm;
        }
        for i in 0..n {
            r[j][i] = if i < j {
                0.
            } else {
                vector_dot(&q[j], &a[i], m)
            };
        }
    }

    let mut wy = [0.; HISTORY_SIZE];
    wy[..m].copy_from_slice(&y[..m]);
    for i in (0..n).rev() {
        out_b[i] = vector_dot(&q[i], &wy, m);
        for j in (i + 1..n).rev() {
            out_b[i] -= r[i][j] * out_b[j];
        }
        out_b[i] /= r[i][i];
    }

    let mut ymean = 0.;
    for &value in y.iter().take(m) {
        ymean += value;
    }
    ymean /= m as f32;
    let mut sserr = 0.;
    let mut sstot = 0.;
    for h in 0..m {
        let mut err = y[h] - out_b[0];
        let mut term = 1.;
        for &coefficient in out_b.iter().take(n).skip(1) {
            term *= x[h];
            err -= term * coefficient;
        }
        sserr += err * err;
        let var = y[h] - ymean;
        sstot += var * var;
    }
    Some(if sstot > 0.000001 {
        1. - sserr / sstot
    } else {
        1.
    })
}

fn vector_dot(a: &[f32], b: &[f32], m: usize) -> f32 {
    let mut result = 0.;
    for i in 0..m {
        result += a[i] * b[i];
    }
    result
}

fn vector_norm(a: &[f32], m: usize) -> f32 {
    let mut result = 0.;
    for &value in a.iter().take(m) {
        result += value * value;
    }
    result.sqrt()
}

fn micros(time: Duration) -> i64 {
    time.as_micros().min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPSILON: f32 = 0.01;

    fn time(microseconds: i64) -> Duration {
        Duration::from_micros(microseconds as u64)
    }

    fn add_one(
        state: &mut VelocityTrackerState,
        action: MotionAction,
        at: i64,
        id: u32,
        x: f32,
        y: f32,
    ) {
        let pointers = [PointerSample { id, x, y }];
        state.add_event(&MotionEvent {
            action,
            time: time(at),
            pointers: &pointers,
        });
    }

    fn add_all(
        state: &mut VelocityTrackerState,
        action: MotionAction,
        at: i64,
        pointers: &[PointerSample],
    ) {
        state.add_event(&MotionEvent {
            action,
            time: time(at),
            pointers,
        });
    }

    fn apply_movement(
        state: &mut VelocityTrackerState,
        p0: (f32, f32),
        v: (f32, f32),
        t0: i64,
        t: i64,
        samples: i64,
    ) {
        let dt = t / samples;
        for i in 0..samples {
            let elapsed = dt * i;
            let seconds = (elapsed as f64 / 1_000_000.) as f32;
            add_one(
                state,
                MotionAction::Move,
                t0 + elapsed,
                0,
                p0.0 + v.0 * seconds,
                p0.1 + v.1 * seconds,
            );
        }
    }

    fn apply_movement_sequence(
        state: &mut VelocityTrackerState,
        p0: (f32, f32),
        v: (f32, f32),
        t0: i64,
        t: i64,
        samples: i64,
    ) {
        add_one(state, MotionAction::Down, t0, 0, p0.0, p0.1);
        apply_movement(state, p0, v, t0, t, samples);
        let seconds = (t as f64 / 1_000_000.) as f32;
        add_one(
            state,
            MotionAction::Up,
            t0 + t,
            0,
            p0.0 + v.0 * seconds,
            p0.1 + v.1 * seconds,
        );
    }

    fn assert_near(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} not within {tolerance} of {expected}"
        );
    }

    #[test]
    fn basic() {
        let p0 = (0., 0.);
        let v = (0., 500.);
        for strategy in [
            VelocityTrackerStrategy::Lsq2,
            VelocityTrackerStrategy::Lsq2Restricted,
        ] {
            let mut state = VelocityTrackerState::new(strategy);
            assert_eq!(0., state.x_velocity(0));
            assert_eq!(0., state.y_velocity(0));

            apply_movement_sequence(&mut state, p0, v, 0, 1_000_000, 60);
            state.compute_current_velocity(1000, 20000.);
            assert_eq!(v.0, state.x_velocity(0));
            assert_near(state.y_velocity(0), v.1, EPSILON * v.1);
            assert_eq!(v.0, state.x_velocity(-1));
            assert_near(state.y_velocity(-1), v.1, EPSILON * v.1);
            assert_eq!(0., state.x_velocity(1));
            assert_eq!(0., state.y_velocity(1));
            assert_eq!(0., state.x_velocity(7));
            assert_eq!(0., state.y_velocity(7));

            add_one(&mut state, MotionAction::Cancel, 1_010_000, 0, 0., 0.);
            state.compute_current_velocity(1000, 20000.);
            assert_near(state.y_velocity(0), v.1, EPSILON * v.1);
            state.clear();
            state.compute_current_velocity(1000, 20000.);
            assert_eq!(0., state.x_velocity(0));
            assert_eq!(0., state.y_velocity(0));
        }
    }

    #[test]
    fn max_velocity() {
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        apply_movement_sequence(&mut state, (0., 0.), (-50000., 50000.), 0, 20_000, 3);

        state.compute_current_velocity(1000, 100.);
        assert_near(state.x_velocity(0), -100., EPSILON);
        assert_near(state.y_velocity(0), 100., EPSILON);

        state.compute_current_velocity(1000, 1000.);
        assert_near(state.x_velocity(0), -1000., EPSILON);
        assert_near(state.y_velocity(0), 1000., EPSILON);
    }

    #[test]
    fn varying_velocity() {
        let fast = (0., 500.);
        let slow = (0., 250.);
        for strategy in [
            VelocityTrackerStrategy::Lsq2,
            VelocityTrackerStrategy::Lsq2Restricted,
        ] {
            let mut state = VelocityTrackerState::new(strategy);
            let mut p = (0., 0.);
            let mut t = 0;
            let duration = 100_000;
            add_one(&mut state, MotionAction::Down, t, 0, p.0, p.1);

            apply_movement(&mut state, p, fast, t, duration, 12);
            state.compute_current_velocity(1000, 20000.);
            let mut old_y = state.y_velocity(0);

            p.1 += fast.1 * 0.1;
            t += duration;
            apply_movement(&mut state, p, slow, t, duration, 12);
            state.compute_current_velocity(1000, 20000.);
            let mut current_y = state.y_velocity(0);
            assert!(fast.1 > current_y, "{current_y}");
            assert!(old_y > current_y, "{old_y} then {current_y}");
            old_y = current_y;

            p.1 += slow.1 * 0.1;
            t += duration;
            apply_movement(&mut state, p, fast, t, duration, 12);
            state.compute_current_velocity(1000, 20000.);
            current_y = state.y_velocity(0);
            assert!(slow.1 < current_y, "{current_y}");
            assert!(old_y < current_y, "{old_y} then {current_y}");
        }
    }

    #[test]
    fn delayed_action_up() {
        let v = (-50000., 50000.);
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
        apply_movement(&mut state, (0., 0.), v, 0, 20_000, 10);
        state.compute_current_velocity(1000, 1000.);
        assert_near(state.x_velocity(0), -1000., EPSILON);
        assert_near(state.y_velocity(0), 1000., EPSILON);

        let seconds = 0.02;
        add_one(
            &mut state,
            MotionAction::Up,
            120_000,
            0,
            v.0 * seconds,
            v.1 * seconds,
        );
        state.compute_current_velocity(1000, 1000.);
        assert_eq!(0., state.x_velocity(0));
        assert_eq!(0., state.y_velocity(0));
    }

    #[test]
    fn no_direction_reversal() {
        let mut unrestricted = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        let mut restricted = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2Restricted);
        let mut y = 0.;
        for state in [&mut unrestricted, &mut restricted] {
            add_one(state, MotionAction::Down, 0, 0, 0., 0.);
        }
        for i in 0..60 {
            if i < 50 {
                y += 10.;
            }
            for state in [&mut unrestricted, &mut restricted] {
                add_one(state, MotionAction::Move, i * 1_000, 0, 0., y);
            }
        }

        restricted.compute_current_velocity(1000, 20000.);
        assert_eq!(0., restricted.x_velocity(0));
        assert_eq!(0., restricted.y_velocity(0));

        unrestricted.compute_current_velocity(1000, 20000.);
        assert_eq!(0., unrestricted.x_velocity(0));
        assert!(
            unrestricted.y_velocity(0) < 0.,
            "{}",
            unrestricted.y_velocity(0)
        );
    }

    #[test]
    fn horizon_excludes_movement_over_100ms_old() {
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
        for step in 1..=30 {
            let at = step * 10_000;
            let x = if at <= 150_000 {
                at as f32 / 1_000.
            } else {
                150. - (at - 150_000) as f32 / 2_000.
            };
            add_one(&mut state, MotionAction::Move, at, 0, x, 0.);
        }
        state.compute_current_velocity(1000, 20000.);
        assert_near(state.x_velocity(0), -500., 1.);
    }

    #[test]
    fn movement_gap_of_40ms_clears_history() {
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
        for step in 1..=4 {
            add_one(
                &mut state,
                MotionAction::Move,
                step * 10_000,
                0,
                step as f32 * 100.,
                0.,
            );
        }
        add_one(&mut state, MotionAction::Move, 90_000, 0, 400., 0.);
        add_one(&mut state, MotionAction::Move, 100_000, 0, 390., 0.);
        add_one(&mut state, MotionAction::Move, 110_000, 0, 380., 0.);
        state.compute_current_velocity(1000, 20000.);
        assert_near(state.x_velocity(0), -1000., 1.);
    }

    #[test]
    fn history_is_limited_to_twenty_movements() {
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
        let mut x = 0.;
        for step in 1..=25 {
            if step <= 5 {
                x += 10.;
            } else {
                x -= 1.;
            }
            add_one(&mut state, MotionAction::Move, step * 2_000, 0, x, 0.);
        }
        state.compute_current_velocity(1000, 20000.);
        assert_near(state.x_velocity(0), -500., 1.);
    }

    #[test]
    fn pointer_up_uses_the_80ms_stopped_threshold() {
        for (up_at, expected) in [(99_000, 1000.), (100_000, 0.)] {
            let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
            add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
            add_one(&mut state, MotionAction::Move, 10_000, 0, 10., 0.);
            add_one(&mut state, MotionAction::Move, 20_000, 0, 20., 0.);
            add_one(&mut state, MotionAction::Up, up_at, 0, 20., 0.);
            state.compute_current_velocity(1000, 20000.);
            assert_near(state.x_velocity(0), expected, 1.);
        }
    }

    #[test]
    fn pointer_ids_and_the_active_pointer_are_tracked() {
        let mut state = VelocityTrackerState::new(VelocityTrackerStrategy::Lsq2);
        add_one(&mut state, MotionAction::Down, 0, 0, 0., 0.);
        let mut both = [
            PointerSample {
                id: 0,
                x: 1.,
                y: 0.,
            },
            PointerSample {
                id: 1,
                x: 0.,
                y: 0.,
            },
        ];
        add_all(
            &mut state,
            MotionAction::PointerDown { action_index: 1 },
            10_000,
            &both,
        );
        both[0].x = 2.;
        both[1].x = 5.;
        add_all(&mut state, MotionAction::Move, 20_000, &both);
        both[0].x = 3.;
        both[1].x = 10.;
        add_all(&mut state, MotionAction::Move, 30_000, &both);

        state.compute_current_velocity(1000, 20000.);
        assert_near(state.x_velocity(0), 100., 1.);
        assert_near(state.x_velocity(1), 500., 1.);
        assert_near(state.x_velocity(-1), 100., 1.);

        both[0].x = 4.;
        both[1].x = 15.;
        add_all(
            &mut state,
            MotionAction::PointerUp { action_index: 0 },
            40_000,
            &both,
        );
        state.compute_current_velocity(1000, 20000.);
        assert_near(state.x_velocity(0), 100., 1.);
        assert_near(state.x_velocity(-1), 100., 1.);

        both[1].x = 20.;
        let remaining = [both[1]];
        add_all(&mut state, MotionAction::Move, 50_000, &remaining);
        state.compute_current_velocity(1000, 20000.);
        assert_eq!(0., state.x_velocity(0));
        assert_near(state.x_velocity(1), 500., 1.);
        assert_near(state.x_velocity(-1), 500., 1.);
    }
}
