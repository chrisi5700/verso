//! Saves pictures of the world, to look at the art without starting Verso:
//! `picture <folder> day|evening <width> <height> <second>...`

use image::{Rgba, RgbaImage};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let size = |index: usize| args[index].parse::<usize>().expect("a number");
    let (width, height) = (size(2), size(3));
    let mood = match args[1].as_str() {
        "day" => verso_vers::Mood::Day,
        _ => verso_vers::Mood::Evening,
    };
    let start = Instant::now();
    let world = verso_vers::World::new(width, height, mood, args[1] == "quick");
    println!("prepared in {:?}", start.elapsed());
    for time in &args[4..] {
        let start = Instant::now();
        let picture = world.draw(time.parse().expect("a number"));
        println!("{time}: drawn in {:?}", start.elapsed());
        // On the colour of the editor.
        let on = |part: u8, cover: u8, under: u32| {
            (u32::from(part) + under * (255 - u32::from(cover)) / 255) as u8
        };
        let image = RgbaImage::from_fn(width as u32, height as u32, |x, y| {
            let [red, green, blue, cover] = picture[y as usize * width + x as usize];
            Rgba([
                on(red, cover, 30),
                on(green, cover, 32),
                on(blue, cover, 40),
                255,
            ])
        });
        image
            .save(format!("{}/{}-{time}.png", args[0], args[1]))
            .expect("saved");
    }
}
