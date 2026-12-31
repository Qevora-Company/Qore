fn steps(start: i64) -> i64 {
    let mut n = start;
    let mut count = 0;
    while n != 1 {
        if n % 2 == 0 { n = n / 2 } else { n = n * 3 + 1 }
        count += 1;
    }
    count
}
fn main() {
    let (mut best, mut at) = (0i64, 0i64);
    for i in 1..2000000 {
        let s = steps(i);
        if s > best { best = s; at = i }
    }
    println!("{}", at * 1000 + best);
}
