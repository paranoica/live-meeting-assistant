const ECC: [usize; 9] = [10, 16, 26, 18, 24, 16, 18, 22, 22];
const BLOCKS: [usize; 9] = [1, 1, 1, 2, 2, 4, 4, 4, 5];
const TOTAL: [usize; 9] = [26, 44, 70, 100, 134, 172, 196, 242, 292];
const ALIGN: [&[usize]; 9] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
];

pub struct Qr {
    size: usize,
    dark: Vec<bool>,
}

struct Draft {
    size: usize,
    dark: Vec<bool>,
    fixed: Vec<bool>,
}

fn gf_mul(a: u8, b: u8) -> u8 {
    let mut z = 0u8;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x1D);
        z ^= ((b >> i) & 1) * a;
    }
    z
}

fn generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0; degree];
    poly[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    poly
}

fn remainder(data: &[u8], poly: &[u8]) -> Vec<u8> {
    let mut rest = vec![0; poly.len()];
    for b in data {
        let factor = b ^ rest.remove(0);
        rest.push(0);
        for (r, p) in rest.iter_mut().zip(poly) {
            *r ^= gf_mul(*p, factor);
        }
    }
    rest
}

fn data_codewords(version: usize) -> usize {
    TOTAL[version - 1] - ECC[version - 1] * BLOCKS[version - 1]
}

fn codewords(text: &[u8], version: usize) -> Vec<u8> {
    let room = data_codewords(version);
    let mut bits: Vec<bool> = Vec::new();
    let mut push = |value: usize, len: usize| {
        bits.extend((0..len).rev().map(|i| (value >> i) & 1 == 1));
    };
    push(0b0100, 4);
    push(text.len(), 8);
    text.iter().for_each(|b| push(*b as usize, 8));
    bits.resize((bits.len() + 4).min(room * 8).next_multiple_of(8), false);
    let mut data: Vec<u8> =
        bits.chunks(8).map(|c| c.iter().fold(0, |b, bit| (b << 1) | u8::from(*bit))).collect();
    let missing = room - data.len();
    data.extend([0xEC, 0x11].iter().cycle().take(missing));

    let (blocks, ecc, total) = (BLOCKS[version - 1], ECC[version - 1], TOTAL[version - 1]);
    let short_blocks = blocks - total % blocks;
    let short = total / blocks - ecc;
    let poly = generator(ecc);
    let mut parts = Vec::new();
    let mut at = 0;
    for i in 0..blocks {
        let len = short + usize::from(i >= short_blocks);
        let part = &data[at..at + len];
        parts.push((part, remainder(part, &poly)));
        at += len;
    }
    let mut out = Vec::with_capacity(total);
    for i in 0..=short {
        out.extend(parts.iter().filter_map(|(d, _)| d.get(i)));
    }
    for i in 0..ecc {
        out.extend(parts.iter().map(|(_, e)| e[i]));
    }
    out
}

impl Draft {
    fn set(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.size + x] = dark;
        self.fixed[y * self.size + x] = true;
    }

    fn finder(&mut self, cx: isize, cy: isize) {
        let inside = 0..self.size as isize;
        for dy in -4..=4isize {
            for dx in -4..=4isize {
                let (x, y) = (cx + dx, cy + dy);
                if inside.contains(&x) && inside.contains(&y) {
                    let ring = dx.abs().max(dy.abs());
                    self.set(x as usize, y as usize, ring != 2 && ring != 4);
                }
            }
        }
    }

    fn new(version: usize) -> Self {
        let size = version * 4 + 17;
        let mut d = Self { size, dark: vec![false; size * size], fixed: vec![false; size * size] };
        for i in 0..size {
            d.set(6, i, i % 2 == 0);
            d.set(i, 6, i % 2 == 0);
        }
        let far = size as isize - 4;
        d.finder(3, 3);
        d.finder(far, 3);
        d.finder(3, far);
        let marks = ALIGN[version - 1];
        let last = marks.len().saturating_sub(1);
        for (i, cx) in marks.iter().enumerate() {
            for (j, cy) in marks.iter().enumerate() {
                if (i, j) == (0, 0) || (i, j) == (0, last) || (i, j) == (last, 0) {
                    continue;
                }
                for dy in 0..5usize {
                    for dx in 0..5usize {
                        let ring = dx.abs_diff(2).max(dy.abs_diff(2));
                        d.set(cx + dx - 2, cy + dy - 2, ring != 1);
                    }
                }
            }
        }
        d.format(0);
        if version >= 7 {
            let mut rest = version;
            for _ in 0..12 {
                rest = (rest << 1) ^ ((rest >> 11) * 0x1F25);
            }
            let bits = (version << 12) | rest;
            for i in 0..18 {
                let dark = (bits >> i) & 1 == 1;
                let (a, b) = (size - 11 + i % 3, i / 3);
                d.set(a, b, dark);
                d.set(b, a, dark);
            }
        }
        d
    }

    fn format(&mut self, mask: usize) {
        let mut rest = mask;
        for _ in 0..10 {
            rest = (rest << 1) ^ ((rest >> 9) * 0x537);
        }
        let bits = ((mask << 10) | rest) ^ 0x5412;
        let bit = |i: usize| (bits >> i) & 1 == 1;
        for i in 0..6 {
            self.set(8, i, bit(i));
        }
        self.set(8, 7, bit(6));
        self.set(8, 8, bit(7));
        self.set(7, 8, bit(8));
        for i in 9..15 {
            self.set(14 - i, 8, bit(i));
        }
        for i in 0..8 {
            self.set(self.size - 1 - i, 8, bit(i));
        }
        for i in 8..15 {
            self.set(8, self.size - 15 + i, bit(i));
        }
        self.set(8, self.size - 8, true);
    }

    fn fill(&mut self, data: &[u8]) {
        let mut i = 0;
        let columns = (0..self.size).rev().filter(|x| *x != 6).collect::<Vec<_>>();
        for (n, pair) in columns.chunks(2).enumerate() {
            for step in 0..self.size {
                let y = if n % 2 == 0 { self.size - 1 - step } else { step };
                for x in pair {
                    let at = y * self.size + x;
                    if !self.fixed[at] && i < data.len() * 8 {
                        self.dark[at] = (data[i / 8] >> (7 - i % 8)) & 1 == 1;
                        i += 1;
                    }
                }
            }
        }
    }

    fn masked(&self, mask: usize) -> Qr {
        let mut d = Self { size: self.size, dark: self.dark.clone(), fixed: self.fixed.clone() };
        for y in 0..self.size {
            for x in 0..self.size {
                let rule = match mask {
                    0 => (x + y) % 2,
                    1 => y % 2,
                    2 => x % 3,
                    3 => (x + y) % 3,
                    4 => (x / 3 + y / 2) % 2,
                    5 => x * y % 2 + x * y % 3,
                    6 => (x * y % 2 + x * y % 3) % 2,
                    _ => ((x + y) % 2 + x * y % 3) % 2,
                };
                let at = y * self.size + x;
                d.dark[at] ^= rule == 0 && !self.fixed[at];
            }
        }
        d.format(mask);
        Qr { size: d.size, dark: d.dark }
    }
}

impl Qr {
    pub fn new(text: &str) -> Option<Self> {
        (0..8).filter_map(|m| Self::with_mask(text, m)).min_by_key(Self::penalty)
    }

    fn with_mask(text: &str, mask: usize) -> Option<Self> {
        let version = (1..=9).find(|v| text.len() + 2 <= data_codewords(*v))?;
        let mut draft = Draft::new(version);
        draft.fill(&codewords(text.as_bytes(), version));
        Some(draft.masked(mask))
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }

    fn penalty(&self) -> usize {
        let n = self.size;
        let mut score = 0;
        for i in 0..n {
            let row: Vec<bool> = (0..n).map(|j| self.dark(j, i)).collect();
            let col: Vec<bool> = (0..n).map(|j| self.dark(i, j)).collect();
            for line in [row, col] {
                score += line
                    .chunk_by(|a, b| a == b)
                    .filter(|run| run.len() >= 5)
                    .map(|run| run.len() - 2)
                    .sum::<usize>();
            }
        }
        for y in 1..n {
            for x in 1..n {
                let c = self.dark(x, y);
                let same = [(x - 1, y), (x, y - 1), (x - 1, y - 1)];
                if same.iter().all(|(x, y)| self.dark(*x, *y) == c) {
                    score += 3;
                }
            }
        }
        let dark = self.dark.iter().filter(|d| **d).count();
        score + (dark * 20).abs_diff(n * n * 10) / (n * n) * 10
    }

    pub fn path(&self) -> String {
        let mut out = String::new();
        for y in 0..self.size {
            for x in 0..self.size {
                if self.dark(x, y) {
                    out.push_str(&format!("M{x} {y}h1v1h-1z"));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(file: &str) -> Vec<Vec<bool>> {
        file.lines().map(|l| l.chars().map(|c| c == '#').collect()).collect()
    }

    fn drawn(qr: &Qr) -> Vec<Vec<bool>> {
        (0..qr.size()).map(|y| (0..qr.size()).map(|x| qr.dark(x, y)).collect()).collect()
    }

    #[test]
    fn it_draws_the_same_code_as_qrencode() {
        let page = format!("https://192.168.100.100:47615/?t={}", "0123456789abcdef".repeat(4));
        for (text, file) in [
            ("LMA", include_str!("../testdata/qr_1.txt")),
            (page.as_str(), include_str!("../testdata/qr_6.txt")),
            (&"x".repeat(150), include_str!("../testdata/qr_8.txt")),
        ] {
            let want = reference(file);
            let hit = (0..8).any(|m| drawn(&Qr::with_mask(text, m).unwrap()) == want);
            assert!(hit, "{text}: no mask gives the reference code");
        }
    }

    #[test]
    fn it_takes_the_smallest_version_and_refuses_what_does_not_fit() {
        assert_eq!(Qr::new("").unwrap().size(), 21);
        assert_eq!(Qr::new(&"a".repeat(14)).unwrap().size(), 21);
        assert_eq!(Qr::new(&"a".repeat(15)).unwrap().size(), 25);
        assert_eq!(Qr::new(&"a".repeat(180)).unwrap().size(), 53);
        assert!(Qr::new(&"a".repeat(181)).is_none());
    }

    #[test]
    fn the_path_has_one_square_per_dark_module() {
        let qr = Qr::new("LMA").unwrap();
        let dark = drawn(&qr).iter().flatten().filter(|d| **d).count();
        assert_eq!(qr.path().matches('M').count(), dark);
        assert!(qr.path().starts_with("M0 0h1v1h-1z"));
    }
}
