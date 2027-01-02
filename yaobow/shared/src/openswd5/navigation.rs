use std::{
    cmp::Reverse,
    collections::{BinaryHeap, VecDeque},
};

use fileformats::swd5::{msk::MskFile, nav::NavGraph};
use radiance::math::Vec3;

use super::scene::{RUN_GROUND_PROBE, WAYPOINT_ARRIVAL_DISTANCE, yaw_deg_to};

const NAV_HEIGHT: f32 = 7.;
const NAV_RADIUS: f32 = 3.5;
const NAV_HEIGHT_CHANGE: f32 = 3.5;
const NAV_SAMPLE_STEP: f32 = 1.;
const NAV_DIRECT_DISTANCE: f32 = 30.;
const NAV_ANCHOR_DISTANCE: f32 = 20.;
const SWD5_WAYPOINT_DEPTH: f32 = 1000.;

pub(super) fn advance_recovery(
    mesh: &MskFile,
    route: &mut VecDeque<Vec3>,
    position: &mut Vec3,
    yaw: &mut f32,
    mut travel: f32,
) -> bool {
    while let Some(&target) = route.front() {
        let delta = Vec3::sub(&target, position);
        let distance = delta.x.hypot(delta.y).hypot(delta.z);
        if distance <= WAYPOINT_ARRIVAL_DISTANCE {
            route.pop_front();
            continue;
        }
        if travel <= 0. {
            return false;
        }
        let step = travel.min(1.).min(distance);
        let t = step / distance;
        let [x, y, z] = [
            position.x + delta.x * t,
            position.y + delta.y * t,
            position.z + delta.z * t,
        ];
        let top = position.y + RUN_GROUND_PROBE;
        let depth = top - y + SWD5_WAYPOINT_DEPTH;
        let Some(floor) = mesh.sample_ground_y(x, z, Some(top), 0., depth) else {
            return true;
        };
        if (floor - position.y).abs() > NAV_HEIGHT_CHANGE {
            return true;
        }
        if delta.x != 0. || delta.z != 0. {
            *yaw = yaw_deg_to(*position, target);
        }
        let next = Vec3::new(x, floor, z);
        if xyz(next) == xyz(*position) {
            return true;
        }
        *position = next;
        travel -= step;
    }
    true
}

pub(super) fn recovery_waypoints(
    nav: &NavGraph,
    mesh: &MskFile,
    mut from: [f32; 3],
    mut target: [f32; 3],
) -> Option<VecDeque<Vec3>> {
    from[1] += NAV_HEIGHT;
    target[1] += NAV_HEIGHT;
    let mut route =
        if distance(from, target) < NAV_DIRECT_DISTANCE && navigable_segment(mesh, from, target) {
            VecDeque::new()
        } else {
            let start = nearest_anchor(nav, mesh, from)?;
            let end = nearest_anchor(nav, mesh, target)?;
            let mut route = weighted_route(nav, start, end)?;
            if route.len() >= 2 && navigable_segment(mesh, from, route[1]) {
                route.pop_front();
            }
            if route.len() >= 2 && navigable_segment(mesh, target, route[route.len() - 2]) {
                route.pop_back();
            }
            route
        };
    route.push_back(target);

    let mut waypoints = VecDeque::with_capacity(route.len());
    for [x, y, z] in route {
        let top = y + RUN_GROUND_PROBE;
        let ground = mesh
            .sample_ground_y(x, z, Some(top), 0., RUN_GROUND_PROBE + SWD5_WAYPOINT_DEPTH)
            .unwrap_or(y);
        let waypoint = Vec3::new(x, ground, z);
        if waypoints.back().copied().map(xyz) != Some(xyz(waypoint)) {
            waypoints.push_back(waypoint);
        }
    }
    Some(waypoints)
}

fn navigable_segment(mesh: &MskFile, from: [f32; 3], to: [f32; 3]) -> bool {
    if mesh.overlaps_sphere(from, NAV_RADIUS) {
        return false;
    }
    let steps = (distance(from, to) / NAV_SAMPLE_STEP).ceil().max(1.) as usize;
    let mut height = from[1];
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let x = from[0] + (to[0] - from[0]) * t;
        let z = from[2] + (to[2] - from[2]) * t;
        let top = height + NAV_HEIGHT;
        let Some(floor) = mesh.sample_ground_y(x, z, Some(top), 0., top + 100_000.) else {
            return false;
        };
        let next_height = floor + NAV_HEIGHT;
        if (next_height - height).abs() > NAV_HEIGHT_CHANGE
            || mesh.overlaps_sphere([x, next_height, z], NAV_RADIUS)
        {
            return false;
        }
        height = next_height;
    }
    (height - to[1]).abs() <= NAV_HEIGHT_CHANGE
}

fn nearest_anchor(nav: &NavGraph, mesh: &MskFile, endpoint: [f32; 3]) -> Option<usize> {
    let mut candidates: Vec<_> = nav
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| !node.links.is_empty())
        .map(|(index, node)| (distance(endpoint, node.position), index))
        .filter(|(distance, _)| *distance < NAV_ANCHOR_DISTANCE)
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates
        .into_iter()
        .find(|&(_, index)| navigable_segment(mesh, endpoint, nav.nodes[index].position))
        .map(|(_, index)| index)
}

fn weighted_route(nav: &NavGraph, start: usize, end: usize) -> Option<VecDeque<[f32; 3]>> {
    let mut costs = vec![f32::INFINITY; nav.nodes.len()];
    let mut previous = vec![None; nav.nodes.len()];
    // Nonnegative finite float costs have the same ordering as their bit patterns.
    let mut open = BinaryHeap::from([Reverse((0_u32, start))]);
    costs[start] = 0.;
    while let Some(Reverse((bits, index))) = open.pop() {
        let cost = f32::from_bits(bits);
        if index == end {
            let mut route = VecDeque::from([nav.nodes[end].position]);
            let mut at = end;
            while let Some(parent) = previous[at] {
                at = parent;
                route.push_front(nav.nodes[at].position);
            }
            return Some(route);
        }
        if cost > costs[index] {
            continue;
        }
        for &(next, weight) in &nav.nodes[index].links {
            let candidate = cost + weight;
            if candidate < costs[next] {
                costs[next] = candidate;
                previous[next] = Some(index);
                open.push(Reverse((candidate.to_bits(), next)));
            }
        }
    }
    None
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

fn xyz(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}
