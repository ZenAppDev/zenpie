use std::cmp::Ordering;

#[inline(never)]
fn compute_sorted_order(len: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&a, &b| cmp(a, b));
    order
}

fn apply_order<T>(slice: &mut [T], mut order: Vec<usize>) {
    for i in 0..order.len() {
        if order[i] == i {
            continue;
        }
        let mut dst = i;
        loop {
            let src = order[dst];
            order[dst] = dst;
            if src == i {
                break;
            }
            slice.swap(dst, src);
            dst = src;
        }
    }
}

pub fn sort_by<T>(slice: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    if slice.len() <= 1 {
        return;
    }
    let order = compute_sorted_order(slice.len(), &mut |a, b| cmp(&slice[a], &slice[b]));
    apply_order(slice, order);
}

pub fn sort_by_key<T, K: Ord>(slice: &mut [T], mut key: impl FnMut(&T) -> K) {
    sort_by(slice, |a, b| key(a).cmp(&key(b)));
}
