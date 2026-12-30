fn letters(n: usize, seed: i64) -> Vec<i64> {
    let mut v = Vec::new();
    let mut x = seed;
    for _ in 0..n {
        x = (x * 48271 + 1) % 2147483647;
        v.push(x % 4);
    }
    v
}
fn lcs(a: &Vec<i64>, b: &Vec<i64>) -> i64 {
    let mut row: Vec<i64> = Vec::new();
    for _ in 0..b.len() + 1 { row.push(0) }
    for i in 0..a.len() {
        let mut diagonal = 0;
        for j in 0..b.len() {
            let above = row[j + 1];
            if a[i] == b[j] { row[j + 1] = diagonal + 1 } else if row[j] > above { row[j + 1] = row[j] }
            diagonal = above;
        }
    }
    row[b.len()]
}
fn main() {
    let a = letters(12000, 7);
    let b = letters(12000, 11);
    println!("{}", lcs(&a, &b));
}
