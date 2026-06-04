#[derive(Debug)]
struct Book {
    title: String,
    price: f32,
}

fn main() {
    let book = Book {
        title: String::from("Rust编程入门"),
        price: 59.9,
    };

    println!("书本信息: {:?}", book);
    println!("书名：{}，价格：{}", book.title, book.price);
}