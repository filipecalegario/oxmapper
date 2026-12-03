//! Typed scalars, timetags and signal histories, ported from libmapper's
//! `value.c` and `mpr_time`.

use alloc::vec;
use alloc::vec::Vec;

/// libmapper type characters. They are kept as raw bytes because the C code
/// compares them numerically: `'d' < 'f' < 'i'`, so a *smaller* byte means a
/// *wider* type.
pub type Type = u8;
pub const INT32: Type = b'i';
pub const FLT: Type = b'f';
pub const DBL: Type = b'd';

/// One evaluation slot, laid out like the C `union { float f; double d; int i; }`
/// on a little-endian machine: `i` and `f` share the low 32 bits.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EVal(pub u64);

impl EVal {
    #[inline]
    pub fn i(self) -> i32 {
        self.0 as u32 as i32
    }
    #[inline]
    pub fn f(self) -> f32 {
        f32::from_bits(self.0 as u32)
    }
    #[inline]
    pub fn d(self) -> f64 {
        f64::from_bits(self.0)
    }
    #[inline]
    pub fn set_i(&mut self, v: i32) {
        self.0 = (self.0 & !0xFFFF_FFFF) | (v as u32 as u64);
    }
    #[inline]
    pub fn set_f(&mut self, v: f32) {
        self.0 = (self.0 & !0xFFFF_FFFF) | (v.to_bits() as u64);
    }
    #[inline]
    pub fn set_d(&mut self, v: f64) {
        self.0 = v.to_bits();
    }
    pub fn from_i(v: i32) -> Self {
        EVal(v as u32 as u64)
    }
    pub fn from_f(v: f32) -> Self {
        EVal(v.to_bits() as u64)
    }
    pub fn from_d(v: f64) -> Self {
        EVal(v.to_bits())
    }
    /// The value as a double, reading it with the given type.
    pub fn get(self, ty: Type) -> f64 {
        match ty {
            INT32 => self.i() as f64,
            FLT => self.f() as f64,
            _ => self.d(),
        }
    }
    /// Store a double converted to the given type (C cast semantics).
    pub fn of(v: f64, ty: Type) -> Self {
        match ty {
            INT32 => EVal::from_i(v as i32),
            FLT => EVal::from_f(v as f32),
            _ => EVal::from_d(v),
        }
    }
    /// Compare the bytes a value of type `ty` occupies, like `memcmp` in C.
    fn same(self, other: EVal, ty: Type) -> bool {
        if ty == DBL {
            self.0 == other.0
        } else {
            self.0 as u32 == other.0 as u32
        }
    }
}

/// An NTP timetag (seconds since 1900 and a 32-bit fraction), as `mpr_time`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Time {
    pub sec: u32,
    pub frac: u32,
}

/// libmapper uses this truncated decimal value of 2^-32.
const MULTIPLIER: f64 = 0.00000000023283064365;

impl Time {
    pub const ZERO: Time = Time { sec: 0, frac: 0 };
    /// `MPR_NOW`. Only used internally while constant folding, where it is never read.
    pub const NOW: Time = Time { sec: 0, frac: 1 };

    pub fn new(sec: u32, frac: u32) -> Self {
        Time { sec, frac }
    }

    /// From microseconds since the Unix epoch.
    pub fn from_unix_micros(us: u64) -> Self {
        let t = crate::osc::TimeTag::from_unix_micros(us).0;
        Time {
            sec: (t >> 32) as u32,
            frac: t as u32,
        }
    }

    pub fn as_dbl(self) -> f64 {
        self.sec as f64 + self.frac as f64 * MULTIPLIER
    }

    pub fn from_dbl(value: f64) -> Self {
        if value > 0.0 {
            let sec = libm::floor(value);
            let rest = value - (sec as u32) as f64;
            Time {
                sec: sec as u32,
                frac: (rest * 4294967296.0) as u32,
            }
        } else {
            Time::ZERO
        }
    }

    pub fn diff(self, r: Time) -> f64 {
        self.sec as f64 - r.sec as f64 + (self.frac as f64 - r.frac as f64) * MULTIPLIER
    }

    pub fn add_dbl(&mut self, mut d: f64) {
        if d == 0.0 {
            return;
        }
        d += self.frac as f64 * MULTIPLIER;
        if d < 0.0 && libm::fabs(libm::floor(d)) > self.sec as f64 {
            *self = Time::ZERO;
        } else {
            let fl = libm::floor(d);
            self.sec = (self.sec as f64 + fl) as u32;
            d -= fl;
            if d < 0.0 {
                self.sec = self.sec.wrapping_sub(1);
                d = 1.0 - d;
            }
            self.frac = (d * 4294967296.0) as u32;
        }
    }

    pub fn compare(self, r: Time) -> i32 {
        if self.sec == r.sec {
            (self.frac > r.frac) as i32 - (self.frac < r.frac) as i32
        } else {
            (self.sec > r.sec) as i32 - (self.sec < r.sec) as i32
        }
    }
}

#[derive(Clone, Debug)]
struct Buffer {
    start: Time,
    samps: Vec<EVal>,
    times: Vec<Time>,
    known: Vec<bool>,
    pos: i32,
    full: bool,
}

impl Buffer {
    fn new(vlen: usize, mlen: usize) -> Self {
        Buffer {
            start: Time::ZERO,
            samps: vec![EVal::default(); vlen * mlen],
            times: vec![Time::ZERO; mlen],
            known: vec![false; vlen],
            pos: -1,
            full: false,
        }
    }
    fn all_known(&self) -> bool {
        self.known.iter().all(|k| *k)
    }
}

/// Current and past values of a signal or variable, per instance (`mpr_value`).
#[derive(Clone, Debug)]
pub struct Value {
    inst: Vec<Buffer>,
    vlen: usize,
    ty: Type,
    mlen: usize,
    num_active: usize,
}

impl Value {
    pub fn new(vlen: usize, ty: Type, mlen: usize, num_inst: usize) -> Self {
        let vlen = vlen.max(1);
        let mlen = mlen.max(1);
        Value {
            inst: (0..num_inst).map(|_| Buffer::new(vlen, mlen)).collect(),
            vlen,
            ty,
            mlen,
            num_active: 0,
        }
    }

    pub fn vlen(&self) -> usize {
        self.vlen
    }
    pub fn ty(&self) -> Type {
        self.ty
    }
    pub fn mlen(&self) -> usize {
        self.mlen
    }
    pub fn num_inst(&self) -> usize {
        self.inst.len()
    }
    pub fn num_active_inst(&self) -> usize {
        self.num_active
    }

    fn buf(&self, inst: usize) -> &Buffer {
        &self.inst[inst % self.inst.len()]
    }
    fn buf_mut(&mut self, inst: usize) -> &mut Buffer {
        let n = self.inst.len();
        &mut self.inst[inst % n]
    }

    fn slot(&self, pos: i32, hist: i32) -> usize {
        let m = self.mlen as i32;
        // int arithmetic in C, wrapping on overflow
        let mut idx = pos.wrapping_add(m).wrapping_add(hist) % m;
        if idx < 0 {
            idx += m;
        }
        idx as usize
    }

    pub fn reset_inst(&mut self, inst: usize, t: Time) {
        if inst >= self.inst.len() {
            return;
        }
        let was_active = self.inst[inst].pos >= 0;
        let b = &mut self.inst[inst];
        b.samps.iter_mut().for_each(|v| *v = EVal::default());
        b.times.iter_mut().for_each(|v| *v = Time::ZERO);
        b.times[0] = t;
        b.known.iter_mut().for_each(|k| *k = false);
        b.pos = -1;
        b.full = false;
        if was_active {
            self.num_active -= 1;
        }
    }

    /// The stored vector at a history offset (0 is the current sample), or
    /// `None` if this instance has no value yet.
    pub fn get(&self, inst: usize, hist: i32) -> Option<&[EVal]> {
        let b = self.buf(inst);
        if b.pos < 0 {
            return None;
        }
        let idx = self.slot(b.pos, hist);
        Some(&b.samps[idx * self.vlen..(idx + 1) * self.vlen])
    }

    pub fn get_mut(&mut self, inst: usize, hist: i32) -> Option<&mut [EVal]> {
        let (pos, vlen) = (self.buf(inst).pos, self.vlen);
        if pos < 0 {
            return None;
        }
        let idx = self.slot(pos, hist);
        Some(&mut self.buf_mut(inst).samps[idx * vlen..(idx + 1) * vlen])
    }

    fn time_idx(&self, inst: usize, hist: i32) -> usize {
        let b = self.buf(inst);
        if b.pos >= 0 {
            self.slot(b.pos, hist)
        } else {
            0
        }
    }

    pub fn time(&self, inst: usize, hist: i32) -> Time {
        self.buf(inst).times[self.time_idx(inst, hist)]
    }

    pub fn set_time(&mut self, inst: usize, hist: i32, t: Time) {
        let pos = self.buf(inst).pos;
        let idx = self.slot(pos, hist);
        self.buf_mut(inst).times[idx] = t;
    }

    pub fn start(&self, inst: usize) -> Time {
        self.buf(inst).start
    }

    pub fn updated_since(&self, inst: usize, then: Time) -> bool {
        let t = self.time(inst, 0);
        t.sec > then.sec || (t.sec == then.sec && t.frac > then.frac)
    }

    pub fn num_samps(&self, inst: usize) -> usize {
        let b = self.buf(inst);
        if b.full {
            self.mlen
        } else {
            (b.pos + 1) as usize
        }
    }

    pub fn has_value(&self, inst: usize) -> bool {
        let b = self.buf(inst);
        b.pos >= 0 && b.all_known()
    }

    pub fn known(&self, inst: usize) -> &[bool] {
        &self.buf(inst).known
    }

    pub fn set_known(&mut self, inst: usize, start: usize, num: usize) {
        let vlen = self.vlen;
        let num = num.min(vlen);
        let b = self.buf_mut(inst);
        let mut i = start;
        for _ in 0..num {
            if i >= vlen {
                i = 0;
            }
            b.known[i] = true;
            i += 1;
        }
    }

    pub fn incr_idx(&mut self, inst: usize, t: Time) {
        let mlen = self.mlen as i32;
        let n = self.inst.len();
        let b = &mut self.inst[inst % n];
        if b.pos < 0 {
            self.num_active += 1;
            b.start = t;
            b.times[0] = t;
        } else if !b.all_known() {
            // don't advance until all vector elements are known
            return;
        }
        b.pos += 1;
        if b.pos >= mlen {
            b.pos = 0;
            b.full = true;
        }
    }

    pub fn decr_idx(&mut self, inst: usize) {
        let mlen = self.mlen as i32;
        let b = self.buf_mut(inst);
        b.pos -= 1;
        if b.pos < 0 {
            b.pos = mlen - 1;
        }
    }

    /// Append a new sample. Returns true if it differs from the previous one.
    pub fn set_next(&mut self, inst: usize, s: &[EVal], t: Time) -> bool {
        let (ty, vlen) = (self.ty, self.vlen);
        let mut changed = true;
        if self.buf(inst).all_known() {
            if let Some(cur) = self.get(inst, 0) {
                changed = !cur.iter().zip(s).all(|(a, b)| a.same(*b, ty));
            }
        } else {
            self.buf_mut(inst).known.iter_mut().for_each(|k| *k = true);
        }
        self.incr_idx(inst, t);
        let dst = self
            .get_mut(inst, 0)
            .expect("value has a sample after incr_idx");
        for (i, d) in dst.iter_mut().enumerate().take(vlen) {
            *d = s[i];
        }
        let idx = self.time_idx(inst, 0);
        self.buf_mut(inst).times[idx] = t;
        changed
    }

    /// Start a new sample that copies the previous one, so that a partial
    /// update keeps the other elements (`mpr_value_cpy_next`).
    pub fn cpy_next(&mut self, inst: usize, t: Time) {
        let b = self.buf(inst);
        if b.pos < 0 {
            self.incr_idx(inst, t);
        } else if b.all_known() {
            let cur: Vec<EVal> = self.get(inst, 0).map(|s| s.to_vec()).unwrap_or_default();
            self.set_next(inst, &cur, t);
        }
    }

    /// Store a sample of another type, converting it (`mpr_value_set_next_coerced`
    /// for numeric types of the same length).
    pub fn set_next_f64(&mut self, inst: usize, s: &[f64], t: Time) {
        let ty = self.ty;
        let vals: Vec<EVal> = (0..self.vlen)
            .map(|i| EVal::of(s[i % s.len().max(1)], ty))
            .collect();
        self.set_next(inst, &vals, t);
    }
}
