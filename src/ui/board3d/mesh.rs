use glam::{vec3, Vec3};
use std::f32::consts::TAU;
use std::ops::Range;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    material: u32,
}

#[derive(Default)]
pub(super) struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

const TABLE: u32 = 0;
const BOARD: u32 = 1;
const FRAME: u32 = 2;
const LETTER: u32 = 4;
const PIECE: u32 = 5;
const RECESS: u32 = 6;
pub(super) const HEIGHTS: [f32; 6] = [1.14, 1.425, 1.55, 1.15, 1.83, 1.80];

impl Mesh {
    pub fn build() -> (Self, [Range<u32>; 7]) {
        let mut mesh = Self::default();
        let ranges = [
            Self::board,
            Self::pawn,
            Self::knight,
            Self::bishop,
            Self::rook,
            Self::queen,
            Self::king,
        ]
        .map(|build| {
            let start = mesh.indices.len() as u32;
            build(&mut mesh);
            start..mesh.indices.len() as u32
        });
        (mesh, ranges)
    }

    fn vertex(&mut self, p: Vec3, n: Vec3, material: u32) {
        self.vertices.push(Vertex {
            position: p.into(),
            normal: n.into(),
            material,
        });
    }

    fn face(&mut self, points: [Vec3; 4], material: u32) {
        let start = self.vertices.len() as u32;
        let [a, b, _, d] = points;
        let n = (b - a).cross(d - a).normalize();
        for p in points {
            self.vertex(p, n, material);
        }
        self.quad(start, start + 1, start + 2, start + 3);
    }

    fn quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.indices.extend([a, b, c, a, c, d]);
    }

    fn board(&mut self) {
        let corners = |r: f32, y| {
            [
                vec3(-r, y, r),
                vec3(r, y, r),
                vec3(r, y, -r),
                vec3(-r, y, -r),
            ]
        };
        self.face(corners(1., 0.), TABLE);
        self.face(corners(4., 0.), BOARD);
        let mut inner = corners(4., 0.);
        for (r, y, material) in [(4.55, 0., FRAME), (4.49, -0.55, FRAME)] {
            let outer = corners(r, y);
            for i in 0..4 {
                let j = (i + 1) % 4;
                self.face([inner[i], outer[i], outer[j], inner[j]], material);
            }
            inner = outer;
        }
        self.letters();
    }

    // Stroke paths on a 4 by 6 grid, inlaid into the two near rails.
    fn letters(&mut self) {
        let paths = [
            "062046 1434",
            "06003041422303 233344453606",
            "4130100105163645",
            "06003041453606",
            "40000646 0333",
            "400006 0333",
            "41301001051636454323",
            "0006 4046 0343",
            "112026 1636",
            "01103041420646",
            "003041423343453606",
            "4046 400444",
            "4000033344453606",
            "40200105163645443303",
            "004016",
            "103041423313020110 1304051636454433",
        ];
        for (i, path) in paths.iter().enumerate() {
            let x = i as f32 - 3.5;
            let center = if i < 8 {
                vec3(x, 0.011, 4.25)
            } else {
                vec3(-4.25, 0.011, 8. - x)
            };
            for stroke in path.split_whitespace() {
                let mut last: Option<Vec3> = None;
                for pair in stroke.as_bytes().chunks_exact(2) {
                    let p = center + vec3(pair[0] as f32 - 50., 0., pair[1] as f32 - 51.) * 0.040;
                    if let Some(q) = last {
                        let t = (p - q).normalize() * 0.021;
                        let v = t.cross(Vec3::Y);
                        self.face([q - t + v, p + t + v, p + t - v, q - t - v], LETTER);
                    }
                    last = Some(p);
                }
            }
        }
    }

    // Smooth around each ring, but keep the lathe cuts sharp between bands.
    fn turn(&mut self, profile: &[(f32, f32)]) {
        const SEGMENTS: u32 = 32;
        let circle: [_; SEGMENTS as usize] = std::array::from_fn(|j| {
            let (z, x) = (TAU * j as f32 / SEGMENTS as f32).sin_cos();
            vec3(x, 0., z)
        });
        let mut lower = (0., 0.);
        for &(y1, r1) in profile {
            let (y0, r0) = lower;
            lower = (y1, r1);
            let start = self.vertices.len() as u32;
            if r0 == 0. || r1 == 0. {
                let n = if r0 == 0. { -Vec3::Y } else { Vec3::Y };
                let center = Vec3::Y * y1;
                self.vertex(center, n, PIECE);
                for radial in circle {
                    self.vertex(center + radial * (r0 + r1), n, PIECE);
                }
                for j in 0..SEGMENTS {
                    let p = start + 1 + j;
                    let q = start + 1 + (j + 1) % SEGMENTS;
                    self.indices.extend(if r0 == 0. {
                        [start, p, q]
                    } else {
                        [start, q, p]
                    });
                }
                continue;
            }
            for radial in circle {
                let normal = (radial * (y1 - y0) + Vec3::Y * (r0 - r1)).normalize();
                self.vertex(radial * r0 + Vec3::Y * y0, normal, PIECE);
                self.vertex(radial * r1 + Vec3::Y * y1, normal, PIECE);
            }
            for j in 0..SEGMENTS {
                let p = start + 2 * j;
                let q = start + 2 * ((j + 1) % SEGMENTS);
                self.quad(p, p + 1, q + 1, q);
            }
        }
    }

    fn pawn(&mut self) {
        self.turn(&[
            (0., 0.30),
            (0.155, 0.30),
            (0.235, 0.215),
            (0.315, 0.215),
            (0.54, 0.118),
            (0.65, 0.10),
            (0.73, 0.142),
            (0.76, 0.087),
            (0.845, 0.087),
            (0.988, 0.167),
            (1.14, 0.085),
            (1.14, 0.),
        ]);
    }

    fn bishop(&mut self) {
        self.turn(&[
            (0., 0.335),
            (0.155, 0.335),
            (0.24, 0.23),
            (0.325, 0.23),
            (0.82, 0.092),
            (0.92, 0.111),
            (1.245, 0.187),
            (1.335, 0.095),
            (1.385, 0.161),
            (1.55, 0.079),
            (1.55, 0.),
        ]);
    }

    fn rook(&mut self) {
        self.turn(&[
            (0., 0.33),
            (0.155, 0.33),
            (0.295, 0.244),
            (0.86, 0.19),
            (0.94, 0.236),
            (1.15, 0.236),
            (1.15, 0.209),
            (1.085, 0.209),
            (1.085, 0.),
        ]);
    }

    fn queen(&mut self) {
        self.turn(&[
            (0., 0.41),
            (0.19, 0.41),
            (0.225, 0.366),
            (0.345, 0.292),
            (0.405, 0.292),
            (0.77, 0.132),
            (0.985, 0.245),
            (1.04, 0.245),
            (1.23, 0.148),
            (1.43, 0.139),
            (1.70, 0.215),
            (1.70, 0.164),
            (1.78, 0.119),
            (1.78, 0.081),
            (1.83, 0.063),
            (1.83, 0.),
        ]);
    }

    fn king(&mut self) {
        self.turn(&[
            (0., 0.42),
            (0.19, 0.42),
            (0.29, 0.297),
            (0.39, 0.297),
            (0.765, 0.128),
            (0.968, 0.25),
            (1.025, 0.25),
            (1.255, 0.137),
            (1.40, 0.122),
            (1.62, 0.247),
            (1.68, 0.143),
            (1.73, 0.143),
            (1.73, 0.),
        ]);
        for (w, d, lo, hi) in [
            (0.021, 0.021, 1.71, 1.78),
            (0.076, 0.021, 1.76, 1.80),
            (0.021, 0.076, 1.76, 1.80),
        ] {
            let side = [
                vec3(-w, lo, d),
                vec3(w, lo, d),
                vec3(w, hi, d),
                vec3(-w, hi, d),
            ];
            self.face(side, RECESS);
            let back = side.map(|p| vec3(p.x, p.y, -d));
            for i in 0..4 {
                let j = (i + 1) % 4;
                self.face([side[i], back[i], back[j], side[j]], RECESS);
            }
            let mut side = back;
            side.reverse();
            self.face(side, RECESS);
        }
    }

    fn knight(&mut self) {
        self.turn(&[(0., 0.35), (0.155, 0.35), (0.235, 0.255), (0.235, 0.)]);

        // The chest and mane meet at a ridge down the middle of the carving.
        let profile = [
            // depth, height, half-width, ridge depth
            (0.105, 0.235, 0.202, 0.12),
            (0.095, 0.76, 0.187, 0.142),
            (0.12, 1.14, 0.124, 0.04),
            (0.36, 1.37, 0.085, 0.),
            (0.13, 1.37, 0.077, 0.),
            (0.055, 1.415, 0.046, 0.),
            (-0.035, 1.415, 0.084, 0.),
            (-0.16, 1.365, 0.043, 0.),
            (-0.31, 1.335, 0.09, 0.),
            (-0.31, 1.19, 0.085, 0.),
            (-0.245, 1.14, 0.054, 0.),
            (-0.09, 1.18, 0.082, -0.02),
            (-0.085, 0.76, 0.187, -0.135),
            (-0.105, 0.235, 0.202, -0.135),
        ];
        let edge = |i: usize, side: f32| {
            let (z, y, w, ridge) = profile[i];
            vec3(side * w, y, if side == 0. { z + ridge } else { z })
        };
        for side in [-1., 1.] {
            let ear = |x, y, z| vec3(side * x, y, z);
            let corners = [
                ear(0.004, 1.37, 0.13),
                ear(0.032, 1.37, 0.36),
                ear(0.085, 1.37, 0.36),
                ear(0.077, 1.37, 0.13),
            ];
            let mut top = [
                ear(0.012, 1.425, 0.147),
                ear(0.038, 1.425, 0.404),
                ear(0.086, 1.425, 0.404),
                ear(0.075, 1.425, 0.147),
            ];
            for i in 0..4 {
                let j = (i + 1) % 4;
                let (a, b) = if side > 0. { (i, j) } else { (j, i) };
                self.face([corners[a], corners[b], top[b], top[a]], PIECE);
            }
            if side < 0. {
                top.reverse();
            }
            self.face(top, PIECE);
            for i in 0..profile.len() {
                let j = (i + 1) % profile.len();
                let mut points = [edge(i, 0.), edge(i, side), edge(j, side), edge(j, 0.)];
                if side < 0. {
                    points.reverse();
                }
                self.face(points, PIECE);
            }
            for indices in [
                [0, 1, 12, 13],
                [1, 2, 11, 12],
                [2, 3, 4, 5],
                [2, 5, 6, 11],
                [6, 7, 10, 11],
                [7, 8, 9, 10],
            ] {
                let mut points = indices.map(|i| edge(i, side));
                if side > 0. {
                    points.reverse();
                }
                self.face(points, PIECE);
            }
        }
    }
}

#[test]
fn pieces_have_valid_faces_and_match_picking_heights() {
    let (mesh, ranges) = Mesh::build();
    for (range, height) in ranges[1..].iter().zip(HEIGHTS) {
        let mut top = 0_f32;
        let indices = &mesh.indices[range.start as usize..range.end as usize];
        for triangle in indices.chunks_exact(3) {
            let [a, b, c] = std::array::from_fn(|i| {
                let v = mesh.vertices[triangle[i] as usize];
                assert!(Vec3::from(v.normal).is_normalized());
                top = top.max(v.position[1]);
                Vec3::from(v.position)
            });
            assert!((b - a).cross(c - a).length_squared() > 0.);
        }
        assert_eq!(top, height);
    }
}
