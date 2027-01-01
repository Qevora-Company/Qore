struct Node {
    value: i64,
    children: Vec<Node>,
}

fn grow(depth: i64, value: i64) -> Node {
    let mut node = Node { value, children: Vec::new() };
    if depth > 0 {
        node.children.push(grow(depth - 1, value * 2));
        node.children.push(grow(depth - 1, value * 2 + 1));
    }
    node
}

fn total(node: &Node) -> i64 {
    let mut sum = node.value;
    for child in &node.children {
        sum += total(child);
    }
    sum
}

fn main() {
    let keep = grow(18, 1);
    let mut sum = 0;
    for i in 0..40 {
        sum += total(&grow(14, i));
    }
    println!("{}", sum + total(&keep));
}
