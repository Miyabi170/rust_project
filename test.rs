fn take_ref(value: &String) {
    println!("borrowed: {}", value);
}

fn passthrough(value: String) -> String {
    value
}

fn borrow_name<'a>(name: &'a String) -> &'a String {
    name
}

fn main() {
    let value = String::from("Rust ownership");

    {
        let shared = &value;
        take_ref(&value);
        println!("shared: {}", shared);
    }

    let result = passthrough(value);
    let final_name = borrow_name(&result);
    println!("final: {}", final_name);
}