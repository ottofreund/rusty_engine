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
const TRIM: u32 = 3;
const LETTER: u32 = 4;
const PIECE: u32 = 5;
const RECESS: u32 = 6;
const MITRE: u32 = 7;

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
        self.face(corners(60., -0.31), TABLE);
        self.face(corners(4., 0.), BOARD);
        let mut inner = corners(4., 0.);
        for (r, y, material) in [
            (4.025, 0., RECESS),
            (4.044, 0.008, TRIM),
            (4.065, 0.008, RECESS),
            (4.445, 0.008, FRAME),
            (4.457, 0.008, TRIM),
            (4.50, 0.008, FRAME),
            (4.54, -0.025, FRAME),
            (4.55, -0.055, FRAME),
            (4.55, -0.14, FRAME),
            (4.53, -0.16, TRIM),
            (4.50, -0.19, RECESS),
            (4.50, -0.25, FRAME),
            (4.46, -0.30, FRAME),
            (4.39, -0.31, RECESS),
        ] {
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
                    let p = center + vec3(pair[0] as f32 - 50., 0., pair[1] as f32 - 51.) * 0.032;
                    if let Some(q) = last {
                        let t = (p - q).normalize() * 0.012;
                        let v = t.cross(Vec3::Y);
                        self.face([q - t + v, p + t + v, p + t - v, q - t - v], LETTER);
                    }
                    last = Some(p);
                }
            }
        }
    }

    // Loft successive rings, sharing normals around each curved surface.
    fn loft(
        &mut self,
        rows: usize,
        segments: u32,
        material: u32,
        point: impl Fn(usize, f32) -> Vec3,
    ) {
        let start = self.vertices.len() as u32;
        for i in 0..rows {
            for j in 0..segments {
                let a = TAU * j as f32 / segments as f32;
                let tangent = point(i, a + 0.01) - point(i, a - 0.01);
                let up = point((i + 1).min(rows - 1), a) - point(i.saturating_sub(1), a);
                self.vertex(point(i, a), up.cross(tangent).normalize_or_zero(), material);
                if i > 0 {
                    let k = start + i as u32 * segments;
                    let p = k + j;
                    let q = k + (j + 1) % segments;
                    self.quad(p - segments, p, q, q - segments);
                }
            }
        }
    }

    fn turn(&mut self, profile: &[(f32, f32)]) {
        self.loft(profile.len(), 48, PIECE, |i, a| {
            let (y, r) = profile[i];
            vec3(a.cos() * r, y, a.sin() * r)
        });
    }

    fn oval(&mut self, center: Vec3, radii: Vec3, material: u32) {
        self.loft(19, 32, material, |i, a| {
            let b = (i as f32 / 18. - 0.5) * (TAU / 2. - 0.001);
            center + radii * vec3(b.cos() * a.cos(), b.sin(), b.cos() * a.sin())
        });
    }

    fn base(&mut self, r: f32) {
        self.turn(&[
            (0., r * 0.91),
            (0.025, r),
            (0.055, r),
            (0.065, r * 0.97),
            (0.077, r * 0.9),
            (0.088, r * 0.91),
            (0.099, r * 0.99),
            (0.126, r),
            (0.158, r * 0.96),
            (0.194, r * 0.84),
            (0.21, r * 0.72),
            (0.22, r * 0.7),
            (0.238, r * 0.77),
            (0.26, r * 0.76),
            (0.276, r * 0.68),
            (0.276, 0.001),
        ]);
    }

    fn stem(&mut self, r: f32, h: f32) {
        self.base(r);
        self.turn(&[
            (0.27, r * 0.64),
            (0.30, r * 0.58),
            (0.37, r * 0.47),
            (h * 0.61, r * 0.36),
            (h * 0.79, r * 0.33),
            (h - 0.055, r * 0.38),
            (h - 0.04, r * 0.46),
            (h - 0.029, r * 0.57),
            (h - 0.01, r * 0.59),
            (h, r * 0.55),
            (h + 0.009, r * 0.42),
            (h + 0.02, r * 0.45),
            (h + 0.043, r * 0.72),
            (h + 0.065, r * 0.76),
            (h + 0.082, r * 0.73),
            (h + 0.095, r * 0.54),
            (h + 0.095, 0.001),
        ]);
    }

    fn pawn(&mut self) {
        self.base(0.31);
        self.turn(&[
            (0.26, 0.2),
            (0.32, 0.156),
            (0.4, 0.113),
            (0.49, 0.103),
            (0.525, 0.122),
            (0.55, 0.185),
            (0.568, 0.2),
            (0.59, 0.193),
            (0.61, 0.117),
        ]);
        self.oval(vec3(0., 0.748, 0.), Vec3::splat(0.18), PIECE);
    }

    fn bishop(&mut self) {
        self.stem(0.347, 0.785);
        let profile = [
            (0.873, 0.12),
            (0.918, 0.185),
            (0.99, 0.205),
            (1.05, 0.193),
            (1.13, 0.148),
            (1.23, 0.055),
            (1.26, 0.023),
        ];
        self.loft(profile.len(), 48, MITRE, |i, a| {
            let (y, r) = profile[i];
            vec3(r * a.cos(), y, r * a.sin())
        });
        self.oval(vec3(0., 1.268, 0.), Vec3::splat(0.057), PIECE);
    }

    fn rook(&mut self) {
        self.base(0.36);
        self.turn(&[
            (0.26, 0.245),
            (0.31, 0.25),
            (0.33, 0.224),
            (0.39, 0.201),
            (0.7, 0.183),
            (0.76, 0.19),
            (0.781, 0.233),
            (0.81, 0.235),
            (0.82, 0.208),
            (0.84, 0.215),
            (0.88, 0.275),
            (0.9, 0.287),
            (0.976, 0.287),
            (0.98, 0.275),
            (0.98, 0.19),
            (0.97, 0.18),
            (0.93, 0.18),
            (0.93, 0.001),
        ]);
        for i in 0..6 {
            let p = |j: f32, r: f32, y| {
                let a = (i as f32 + j) * TAU / 6.;
                vec3(a.cos() * r, y, a.sin() * r)
            };
            let edge = |j| {
                [
                    p(j, 0.287, 0.971),
                    p(j, 0.287, 1.103),
                    p(j, 0.18, 1.103),
                    p(j, 0.18, 0.971),
                ]
            };
            let mut left = edge(0.);
            let [a, b, c, d] = left;
            self.face([d, c, b, a], PIECE);
            for j in 1..=6 {
                let right = edge(j as f32 * 0.108);
                for k in 0..3 {
                    self.face([left[k], left[k + 1], right[k + 1], right[k]], PIECE);
                }
                left = right;
            }
            self.face(left, PIECE);
        }
    }

    fn queen(&mut self) {
        self.stem(0.39, 0.91);
        self.turn(&[
            (0.99, 0.159),
            (1.04, 0.23),
            (1.08, 0.23),
            (1.11, 0.188),
            (1.15, 0.168),
            (1.19, 0.18),
            (1.22, 0.209),
            (1.227, 0.001),
        ]);
        self.loft(5, 96, PIECE, |i, a| {
            let tooth = (0.5 + 0.5 * (10. * a).cos()).powi(2);
            let r = [0.2, 0.248, 0.265, 0.227, 0.16][i];
            let y = [1.207, 1.291, 1.32, 1.32, 1.21][i];
            vec3(
                a.cos() * r,
                y + if i == 2 || i == 3 { tooth * 0.104 } else { 0. },
                a.sin() * r,
            )
        });
        self.oval(vec3(0., 1.25, 0.), vec3(0.19, 0.142, 0.19), PIECE);
        self.oval(vec3(0., 1.424, 0.), Vec3::splat(0.064), PIECE);
    }

    fn king(&mut self) {
        self.stem(0.405, 0.96);
        self.turn(&[
            (1.05, 0.2),
            (1.08, 0.22),
            (1.1, 0.22),
            (1.12, 0.176),
            (1.16, 0.173),
            (1.26, 0.243),
            (1.3, 0.271),
            (1.334, 0.275),
            (1.36, 0.244),
            (1.37, 0.216),
            (1.392, 0.19),
            (1.41, 0.12),
            (1.42, 0.001),
        ]);
        for (w, d, lo, hi) in [
            (0.041, 0.041, 1.402, 1.586),
            (0.132, 0.044, 1.495, 1.589),
            (0.044, 0.132, 1.495, 1.589),
        ] {
            let side = [
                vec3(-w, lo, d),
                vec3(w, lo, d),
                vec3(w, hi, d),
                vec3(-w, hi, d),
            ];
            self.face(side, PIECE);
            let back = side.map(|p| vec3(p.x, p.y, -d));
            for i in 0..4 {
                let j = (i + 1) % 4;
                self.face([side[i], back[i], back[j], side[j]], PIECE);
            }
            let mut side = back;
            side.reverse();
            self.face(side, PIECE);
        }
    }

    fn knight(&mut self) {
        self.base(0.355);
        self.turn(&[
            (0.27, 0.223),
            (0.29, 0.26),
            (0.32, 0.26),
            (0.34, 0.232),
            (0.34, 0.001),
        ]);
        // Neck, poll, brow, muzzle. The last rings tilt forward under the jaw.
        let rings = [
            (0.32, 0., 0.24, 0.21, 0.),
            (0.4, 0.03, 0.26, 0.207, 0.),
            (0.52, 0.07, 0.229, 0.167, 0.),
            (0.66, 0.124, 0.174, 0.13, 0.),
            (0.8, 0.104, 0.162, 0.108, 0.),
            (0.92, 0.05, 0.179, 0.128, 0.066),
            (1., -0.008, 0.129, 0.154, 0.136),
            (1.005, -0.097, 0.055, 0.144, 0.171),
            (0.985, -0.176, 0., 0.114, 0.137),
            (0.936, -0.241, -0.042, 0.089, 0.104),
            (0.87, -0.329, -0.05, 0.104, 0.096),
            (0.84, -0.369, -0.044, 0.098, 0.075),
            (0.82, -0.393, 0., 0.001, 0.001),
        ];
        self.loft(rings.len(), 40, PIECE, |i, a| {
            let (y, x, r, w, h) = rings[i];
            vec3(x + r * a.cos(), y + h * a.cos(), w * a.sin())
        });
        for side in [-1., 1.] {
            self.loft(7, 16, PIECE, |i, a| {
                let t = i as f32 / 6.;
                let r = (1.01 - t).sqrt();
                vec3(
                    0.015 + 0.059 * r * a.cos() - 0.033 * t,
                    1.083 + 0.226 * t,
                    side * (0.081 + 0.024 * t) + 0.041 * r * a.sin(),
                )
            });
            self.oval(
                vec3(-0.035, 0.945, side * 0.119),
                vec3(0.123, 0.143, 0.049),
                PIECE,
            );
            self.oval(
                vec3(-0.159, 1.043, side * 0.127),
                Vec3::splat(0.027),
                RECESS,
            );
            self.oval(vec3(-0.343, 0.89, side * 0.097), Vec3::splat(0.018), RECESS);
        }
        for i in 0..10 {
            let t = i as f32 / 9.;
            let p = vec3(0.288 - 0.17 * t.powi(4), 0.51 + 0.632 * t, 0.);
            self.oval(p, vec3(0.076, 0.067, 0.057), PIECE);
        }
    }
}
