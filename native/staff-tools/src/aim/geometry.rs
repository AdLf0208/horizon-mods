//! Cheap angular filter first. Only plausible tracks get a bounded terrain check.
use std::collections::{HashMap, VecDeque};

pub type Block = [i32; 3];
type Point = [f64; 3];
pub const INTERVAL: u64 = 4;
pub const HISTORY: u64 = 600;
pub const WINDOW: usize = 5;

#[derive(Clone, Copy)]
pub struct Pose {
    pub tick: u64,
    pub eye: Point,
    pub look: Point,
}

pub fn distance_sq(a: Point, b: Point) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

pub fn center(p: Block) -> Point {
    p.map(|x| f64::from(x) + 0.5)
}

fn angle(a: Point, b: Point) -> f64 {
    let dot: f64 = (0..3).map(|i| a[i] * b[i]).sum();
    dot.clamp(-1., 1.).acos().to_degrees()
}

pub struct Window {
    pub end: usize,
    pub turn: f64,
    pub error: f64,
}

/// A fixed heading or a momentary glance cannot establish changing bearings to a point.
pub fn tracking(
    poses: &VecDeque<Pose>,
    target: Block,
    used_through: Option<u64>,
) -> Option<Window> {
    let goal = center(target);
    let mut run = 0;
    let mut errors = [0.; WINDOW];
    let mut bearings = [[0.; 3]; WINDOW];
    for (i, pose) in poses.iter().enumerate() {
        if used_through.is_some_and(|tick| pose.tick <= tick) {
            continue;
        }
        let distance = distance_sq(goal, pose.eye).sqrt();
        if !(6.0..=20.0).contains(&distance) {
            run = 0;
            continue;
        }
        let bearing = std::array::from_fn(|j| (goal[j] - pose.eye[j]) / distance);
        let error = angle(bearing, pose.look);
        if error > 3.5 {
            run = 0;
            continue;
        }
        errors[i % WINDOW] = error;
        bearings[i % WINDOW] = bearing;
        run += 1;
        if run < WINDOW {
            continue;
        }
        let start = i + 1 - WINDOW;
        let first = poses[start];
        let turn = angle(bearings[start % WINDOW], bearing);
        let mean = errors.iter().sum::<f64>() / WINDOW as f64;
        if pose.tick - first.tick == INTERVAL * (WINDOW - 1) as u64
            && distance_sq(first.eye, pose.eye) >= 4.
            && turn >= 12.
            && angle(first.look, pose.look) >= 10.
            && mean <= 2.
        {
            return Some(Window {
                end: i,
                turn,
                error: mean,
            });
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
pub enum Cell {
    Vein,
    Solid,
    Open,
}

/// Prove occlusion of the *whole* vein. At a plane through a block layer the
/// projection of the bounding box lies within the extrema of its eight corners.
/// A gap anywhere in that rectangle disqualifies the layer.
fn hidden(
    eye: Point,
    low: Block,
    high: Block,
    read: &mut impl FnMut(Block) -> Option<Cell>,
) -> Option<bool> {
    let axis = (0..3).max_by_key(|&i| {
        let x = eye[i].floor() as i32;
        (low[i] - x).max(x - high[i])
    })?;
    let u = (axis + 1) % 3;
    let v = (axis + 2) % 3;
    let origin = eye[axis].floor() as i32;
    if (low[axis]..=high[axis]).contains(&origin) {
        return Some(false);
    }
    let step = if origin < low[axis] { 1 } else { -1 };
    let mut layer = origin + step;
    let mut walls = 0;
    while layer < low[axis] || layer > high[axis] {
        let plane = f64::from(layer) + 0.5;
        let near = (plane - eye[axis]) / (f64::from(low[axis]) - eye[axis]);
        let far = (plane - eye[axis]) / (f64::from(high[axis] + 1) - eye[axis]);
        let range = |i: usize| {
            let at = |x: i32, t: f64| eye[i] + (f64::from(x) - eye[i]) * t;
            let min = at(low[i], near).min(at(low[i], far));
            let max = at(high[i] + 1, near).max(at(high[i] + 1, far));
            (min.floor() as i32)..=(max.floor() as i32)
        };
        let mut p = [0; 3];
        p[axis] = layer;
        let mut full = true;
        'rectangle: for a in range(u) {
            p[u] = a;
            for b in range(v) {
                p[v] = b;
                if read(p)? != Cell::Solid {
                    full = false;
                    break 'rectangle;
                }
            }
        }
        if full {
            walls += 1;
            if walls == 2 {
                return Some(true);
            }
        }
        layer += step;
    }
    Some(false)
}

// Walk grid crossings in distance order, advancing tied axes together so
// a ray touching only a corner does not enter either neighboring cell.
fn first_surface(
    pose: &Pose,
    read: &mut impl FnMut(Block) -> Option<Cell>,
) -> Option<Option<Point>> {
    let mut block = pose.eye.map(|x| x.floor() as i32);
    let step = pose.look.map(|v| if v < 0. { -1 } else { 1 });
    let mut distance = 0.;
    while distance <= 21. {
        if read(block)? == Cell::Solid {
            return Some(Some(std::array::from_fn(|i| {
                pose.eye[i] + distance * pose.look[i]
            })));
        }
        let crossing: Point = std::array::from_fn(|i| {
            if pose.look[i] == 0. {
                return f64::INFINITY;
            }
            let boundary = block[i] + step[i].max(0);
            (f64::from(boundary) - pose.eye[i]) / pose.look[i]
        });
        distance = crossing.into_iter().fold(f64::INFINITY, f64::min);
        for i in 0..3 {
            if crossing[i] == distance {
                block[i] += step[i];
            }
        }
    }
    Some(None)
}

/// A real point on the visible cave wall can line up with a deeper ore.
/// Reject if that point explains the changing view about as well as the ore.
fn surface_fit(
    poses: &[Pose],
    error: f64,
    read: &mut impl FnMut(Block) -> Option<Cell>,
) -> Option<bool> {
    for pose in poses {
        let Some(point) = first_surface(pose, read)? else {
            continue;
        };
        let mut total = 0.;
        for other in poses {
            let distance = distance_sq(other.eye, point).sqrt();
            if distance < 0.01 {
                return None;
            }
            total += angle(
                other.look,
                std::array::from_fn(|j| (point[j] - other.eye[j]) / distance),
            );
        }
        if total / poses.len() as f64 <= error + 1. {
            return Some(true);
        }
    }
    Some(false)
}

pub fn concealed(
    poses: &VecDeque<Pose>,
    window: &Window,
    target: Block,
    lookup: impl FnMut(Block) -> Option<Cell>,
) -> Option<bool> {
    check(poses, Some(window), target, lookup)
}

pub fn occluded(
    poses: &VecDeque<Pose>,
    target: Block,
    lookup: impl FnMut(Block) -> Option<Cell>,
) -> Option<bool> {
    check(poses, None, target, lookup)
}

pub fn bearing_error(pose: Pose, target: Block) -> u16 {
    let goal = center(target);
    let length = distance_sq(goal, pose.eye).sqrt();
    let bearing = std::array::from_fn(|i| (goal[i] - pose.eye[i]) / length);
    angle(bearing, pose.look).round() as u16
}

fn check(
    poses: &VecDeque<Pose>,
    window: Option<&Window>,
    target: Block,
    mut lookup: impl FnMut(Block) -> Option<Cell>,
) -> Option<bool> {
    let mut cache = HashMap::new();
    cache.insert(target, Cell::Vein);
    let mut read = |p| {
        if let Some(&cell) = cache.get(&p) {
            return Some(cell);
        }
        if cache.len() >= 768 {
            return None;
        }
        let cell = lookup(p)?;
        cache.insert(p, cell);
        Some(cell)
    };
    let mut low = target;
    let mut high = target;
    let mut vein = vec![target];
    let mut index = 0;
    while index < vein.len() {
        let [x, y, z] = vein[index];
        index += 1;
        for a in x - 1..=x + 1 {
            for b in y - 1..=y + 1 {
                for c in z - 1..=z + 1 {
                    let p = [a, b, c];
                    if read(p)? == Cell::Vein && !vein.contains(&p) {
                        if vein.len() >= 32 {
                            return None;
                        }
                        vein.push(p);
                        for i in 0..3 {
                            low[i] = low[i].min(p[i]);
                            high[i] = high[i].max(p[i]);
                        }
                    }
                }
            }
        }
    }
    // Even an earlier view while facing away is grounds to withhold evidence.
    for pose in poses.iter().take(window.map_or(poses.len(), |w| w.end + 1)) {
        if !hidden(pose.eye, low, high, &mut read)? {
            return Some(false);
        }
    }
    let Some(window) = window else {
        return Some(!poses.is_empty());
    };
    let samples: [Pose; WINDOW] = std::array::from_fn(|i| poses[window.end + 1 - WINDOW + i]);
    Some(!surface_fit(&samples, window.error, &mut read)?)
}

#[cfg(test)]
#[test]
fn a_grazing_ray_hits_the_near_surface_before_the_deeper_wall() {
    let pose = Pose {
        tick: 0,
        eye: [0.5, 0.5, 0.6],
        look: [0.8, 0., 0.6],
    };
    // Enters x=1 at distance 0.625 and leaves z=0 at 2/3.
    let point = first_surface(&pose, &mut |p| {
        Some(if p == [1, 0, 0] || p[0] == 3 {
            Cell::Solid
        } else {
            Cell::Open
        })
    })
    .unwrap()
    .unwrap();
    assert_eq!(point.map(|x| x.floor() as i32), [1, 0, 0]);
}
