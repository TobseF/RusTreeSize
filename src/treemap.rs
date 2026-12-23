//! Squarified treemap (Bruls et al.), shared by the tile view of the GUI and the snapshot thumbnail.

/// `vals` descending, sum = area of the rectangle. Returns one `[x, y, width, height]` per value.
pub fn squarify(vals: &[f64], [mut x, mut y, mut w, mut h]: [f64; 4]) -> Vec<[f64; 4]> {
    let mut out = Vec::with_capacity(vals.len());
    let mut i = 0;
    while i < vals.len() {
        let side = w.min(h).max(1e-9);
        let mut j = i;
        let mut sum = 0.0;
        let mut best = f64::MAX;
        while j < vals.len() {
            let s2 = sum + vals[j];
            let rmax = vals[i];
            let rmin = vals[j];
            let worst = ((side * side * rmax) / (s2 * s2)).max((s2 * s2) / (side * side * rmin.max(1e-9)));
            if worst > best {
                break;
            }
            best = worst;
            sum = s2;
            j += 1;
        }
        let row = &vals[i..j];
        if w >= h {
            let sw = if h > 0.0 { sum / h } else { 0.0 };
            let mut yy = y;
            for v in row {
                let hh = if sw > 0.0 { v / sw } else { 0.0 };
                out.push([x, yy, sw, hh]);
                yy += hh;
            }
            x += sw;
            w -= sw;
        } else {
            let sh = if w > 0.0 { sum / w } else { 0.0 };
            let mut xx = x;
            for v in row {
                let ww = if sh > 0.0 { v / sh } else { 0.0 };
                out.push([xx, y, ww, sh]);
                xx += ww;
            }
            y += sh;
            h -= sh;
        }
        i = j;
    }
    out
}
