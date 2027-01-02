//! Saves pictures of the world, to look at the art without starting Verso:
//! `picture <folder> day|evening|quick <width> <height> <second>...`

use image::{Rgba, RgbaImage};
use std::time::Instant;
use verso_vers::{Mood, Painter, Surface, World};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [width, height] = [2, 3].map(|index| args[index].parse::<usize>().expect("a number"));
    let mood = match args[1].as_str() {
        "day" => Mood::Day,
        _ => Mood::Evening,
    };
    let start = Instant::now();
    let surface = Surface::new().expect("a graphics card");
    let painter = Painter::new(surface.device(), surface.queue(), Surface::FORMAT);
    let painter = painter.expect("models and shaders");
    println!("graphics card ready in {:?}", start.elapsed());
    let start = Instant::now();
    let world = World::new(&painter, [width, height], mood, args[1] == "quick");
    let world = world.expect("a house");
    println!("light worked out in {:?}", start.elapsed());
    // On the colour of the editor.
    let under = [30., 32., 40.].map(|part: f32| part / 255.);
    let draw = |time: f32| {
        let picture = surface.picture([width, height], |encoder, view| {
            world.draw(&painter, time, under, encoder, view);
        });
        picture.expect("a picture")
    };
    for time in &args[4..] {
        let start = Instant::now();
        let picture = draw(time.parse().expect("a number"));
        println!("{time}: drawn in {:?}", start.elapsed());
        let image = RgbaImage::from_fn(width as u32, height as u32, |x, y| {
            let at = (y as usize * width + x as usize) * 4;
            Rgba([picture[at + 2], picture[at + 1], picture[at], 255])
        });
        let path = format!("{}/{}-{time}.png", args[0], args[1]);
        image.save(path).expect("saved");
    }
    let start = Instant::now();
    for step in 0..100 {
        draw(step as f32 * 0.05);
    }
    println!("100 more in {:?}", start.elapsed());
}
