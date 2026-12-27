// SPDX-License-Identifier: GPL-3.0-or-later
//! Tile encoder for the packer (feature `write`), tests and the fuzz
//! harness. Not part of the shipped core.

use alloc::vec::Vec;

use super::{Feature, GeomType, Geometry, Layer, Tile, Value};

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_key(out: &mut Vec<u8>, field: u32, wire: u8) {
    put_varint(out, (u64::from(field) << 3) | u64::from(wire));
}

fn put_bytes(out: &mut Vec<u8>, field: u32, b: &[u8]) {
    put_key(out, field, 2);
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

fn put_packed(out: &mut Vec<u8>, field: u32, vals: &[u32]) {
    if vals.is_empty() {
        return;
    }
    let mut body = Vec::new();
    for &v in vals {
        put_varint(&mut body, u64::from(v));
    }
    put_bytes(out, field, &body);
}

fn zz32(v: i32) -> u32 {
    ((v << 1) ^ (v >> 31)) as u32
}

fn encode_value(v: &Value) -> Vec<u8> {
    let mut o = Vec::new();
    match v {
        Value::String(s) => put_bytes(&mut o, 1, s.as_bytes()),
        Value::Float(f) => {
            put_key(&mut o, 2, 5);
            o.extend_from_slice(&f.to_le_bytes());
        }
        Value::Double(d) => {
            put_key(&mut o, 3, 1);
            o.extend_from_slice(&d.to_le_bytes());
        }
        Value::Int(i) => {
            put_key(&mut o, 4, 0);
            put_varint(&mut o, *i as u64);
        }
        Value::Uint(u) => {
            put_key(&mut o, 5, 0);
            put_varint(&mut o, *u);
        }
        Value::Bool(b) => {
            put_key(&mut o, 7, 0);
            put_varint(&mut o, u64::from(*b));
        }
    }
    o
}

fn encode_feature(f: &Feature) -> Vec<u8> {
    let mut o = Vec::new();
    if let Some(id) = f.id {
        put_key(&mut o, 1, 0);
        put_varint(&mut o, id);
    }
    put_packed(&mut o, 2, &f.tags);
    put_key(&mut o, 3, 0);
    put_varint(
        &mut o,
        match f.kind {
            GeomType::Unknown => 0,
            GeomType::Point => 1,
            GeomType::LineString => 2,
            GeomType::Polygon => 3,
        },
    );
    put_packed(&mut o, 4, &f.geometry);
    o
}

fn encode_layer(l: &Layer) -> Vec<u8> {
    let mut o = Vec::new();
    put_bytes(&mut o, 1, l.name.as_bytes());
    for f in &l.features {
        put_bytes(&mut o, 2, &encode_feature(f));
    }
    for k in &l.keys {
        put_bytes(&mut o, 3, k.as_bytes());
    }
    for v in &l.values {
        put_bytes(&mut o, 4, &encode_value(v));
    }
    put_key(&mut o, 5, 0);
    put_varint(&mut o, u64::from(l.extent));
    put_key(&mut o, 15, 0);
    put_varint(&mut o, 2);
    o
}

/// Encodes a tile to MVT bytes.
pub fn encode(tile: &Tile) -> Vec<u8> {
    let mut o = Vec::new();
    for l in &tile.layers {
        put_bytes(&mut o, 3, &encode_layer(l));
    }
    o
}

struct Cursor {
    x: i32,
    y: i32,
    out: Vec<u32>,
}

impl Cursor {
    fn cmd(&mut self, id: u32, count: usize) {
        self.out.push(id | ((count as u32) << 3));
    }
    fn pt(&mut self, p: [i32; 2]) {
        self.out.push(zz32(p[0].wrapping_sub(self.x)));
        self.out.push(zz32(p[1].wrapping_sub(self.y)));
        self.x = p[0];
        self.y = p[1];
    }
    fn path(&mut self, pts: &[[i32; 2]], close: bool) {
        let Some((first, rest)) = pts.split_first() else {
            return;
        };
        self.cmd(1, 1);
        self.pt(*first);
        if !rest.is_empty() {
            self.cmd(2, rest.len());
            for p in rest {
                self.pt(*p);
            }
        }
        if close {
            self.cmd(7, 1);
        }
    }
}

/// Encodes geometry to MVT command integers. Rings are written as given
/// (open); the caller picks the winding.
pub fn encode_geometry(g: &Geometry) -> Vec<u32> {
    let mut c = Cursor {
        x: 0,
        y: 0,
        out: Vec::new(),
    };
    match g {
        Geometry::Points(pts) => {
            if !pts.is_empty() {
                c.cmd(1, pts.len());
                for p in pts {
                    c.pt(*p);
                }
            }
        }
        Geometry::Lines(lines) => {
            for l in lines {
                c.path(l, false);
            }
        }
        Geometry::Polygons(polys) => {
            for p in polys {
                c.path(&p.exterior, true);
                for h in &p.holes {
                    c.path(h, true);
                }
            }
        }
    }
    c.out
}
