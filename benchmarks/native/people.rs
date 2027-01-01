use std::fmt::Write;

struct Person {
    name: String,
    team: String,
    score: i64,
}

fn parse(line: &str) -> Person {
    let parts: Vec<&str> = line.split(',').collect();
    Person { name: parts[0].to_string(), team: parts[1].to_string(), score: parts[2].parse().unwrap_or(0) }
}

fn main() {
    let mut source = String::new();
    let mut seed: i64 = 7;
    for _ in 0..200000 {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        writeln!(source, "person{},team{},{}", seed / 1024, seed / 65536 % 100, seed % 1000).unwrap();
    }
    let mut people: Vec<Person> = Vec::new();
    for line in source.lines() {
        people.push(parse(line));
    }
    let mut names: Vec<String> = Vec::new();
    let mut sum = 0;
    for p in &people {
        if p.team == "team42" || p.score > 500 {
            names.push(p.name.clone());
            sum += p.score;
        }
    }
    names.sort();
    let all = names.join(" ");
    println!("{} {} {} {} {}", names.len(), sum, all.len(), names[0], names[names.len() - 1]);
}
