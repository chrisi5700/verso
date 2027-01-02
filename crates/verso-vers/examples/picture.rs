//! Saves pictures of the world, to look at models without starting Verso:
//! `picture <folder> <world.vers or -> <place> day|evening <width>x<height>
//! <guests> <second>...`
//!
//! `picture <folder> previews` saves one of everything in the catalog, as in
//! the shop, and `picture <folder> preview <id>` a large one of an item.
//!
//! Guests are such as `claude:read,codex:ask,claude:queue1`. One with a `+`
//! in front works for the one before it.

use image::{Rgba, RgbaImage};
use std::collections::BTreeMap;
use std::time::Instant;
use verso_vers::{
    Doing, Files, Guest, Home, Kind, Library, Life, Live, Look, Mood, Painter, Preview, Room,
    Surface, View,
};

fn guest(index: usize, text: &str, all: &[Guest]) -> Guest {
    let small = text.strip_prefix('+');
    let (kind, doing) = small.unwrap_or(text).split_once(':').expect("kind:doing");
    let doing = match doing {
        "think" => Doing::Think,
        "read" => Doing::Read,
        "edit" => Doing::Edit,
        "command" => Doing::Command,
        "write" => Doing::Write,
        "watch" => Doing::Watch,
        "tend" => Doing::Tend,
        "ask" => Doing::Ask,
        "news" => Doing::News,
        "failed" => Doing::Failed,
        "pack" => Doing::Pack,
        "rest" => Doing::Rest,
        "unknown" => Doing::Unknown,
        _ => match doing.strip_prefix("queue") {
            Some(before) => Doing::Queue(before.parse().expect("a number")),
            None => Doing::Idle,
        },
    };
    let mut parents = all.iter().rev().filter(|one| one.parent.is_none());
    Guest {
        id: index as u64 + 1,
        kind: match kind {
            "claude" => Kind::Claudlet,
            "codex" => Kind::Dot,
            _ => Kind::Parcel,
        },
        parent: small.and_then(|_| parents.next().map(|one| one.id)),
        doing,
    }
}

fn save(picture: &[u8], [width, height]: [usize; 2], path: &str) {
    let image = RgbaImage::from_fn(width as u32, height as u32, |x, y| {
        let at = (y as usize * width + x as usize) * 4;
        Rgba([picture[at + 2], picture[at + 1], picture[at], 255])
    });
    image.save(path).expect("saved");
}

/// All of them in one picture, in the order of the catalog, or only one.
fn previews(folder: &str, only: Option<&str>) {
    let (each, in_row) = if only.is_some() { (800, 1) } else { (220, 9) };
    let library = Library::load(&Files::new()).expect("models");
    let surface = Surface::new().expect("a graphics card");
    let painter = Painter::new(surface.device(), surface.queue(), Surface::FORMAT, &library)
        .expect("shaders");
    let under = [43., 45., 55.].map(|part: f32| part / 255.);
    let catalog = &library.catalog;
    let ids = catalog.places.iter().map(|place| &place.id);
    let ids = ids.chain(catalog.items.iter().map(|item| &item.id));
    let ids: Vec<_> = ids.chain(catalog.arts.iter().map(|art| &art.id)).collect();
    let mut all: Vec<_> = ids.into_iter().map(|id| Preview::Thing(id)).collect();
    let worn = catalog.wears.iter().flat_map(|wear| {
        let model = library.model(&wear.id).expect("a model");
        Kind::PROVIDERS.map(|kind| (kind, vec![(wear.slot, model.mesh_for(kind))]))
    });
    let worn: Vec<(Kind, Look)> = worn.collect();
    all.extend(worn.iter().map(|(kind, look)| Preview::Worn(*kind, look)));
    if let Some(only) = only {
        all = vec![Preview::Thing(only)];
    }
    let high = all.len().div_ceil(in_row) * each;
    let mut sheet = vec![0; in_row * each * high * 4];
    let start = Instant::now();
    for (index, what) in all.into_iter().enumerate() {
        let made = View::preview(&painter, &library, what, [each; 2]);
        let (view, scene) = made.expect("a preview");
        let picture = surface.picture([each; 2], |encoder, texture| {
            view.draw(&painter, &scene, 1., under, encoder, texture);
        });
        let picture = picture.expect("a picture");
        let (left, top) = (index % in_row * each, index / in_row * each);
        for (y, row) in picture.chunks(each * 4).enumerate() {
            let at = ((top + y) * in_row * each + left) * 4;
            sheet[at..at + each * 4].copy_from_slice(row);
        }
    }
    println!("previews in {:?}", start.elapsed());
    save(
        &sheet,
        [in_row * each, high],
        &format!("{folder}/{}.png", only.unwrap_or("previews")),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [folder, what] = &args[..]
        && what == "previews"
    {
        return previews(folder, None);
    }
    if let [folder, what, id] = &args[..]
        && what == "preview"
    {
        return previews(folder, Some(id));
    }
    let [folder, world, place, mood, size, guests, times @ ..] = &args[..] else {
        panic!("see the top of this file");
    };
    let (width, height) = size.split_once('x').expect("a size");
    let size = [width, height].map(|length| length.parse::<usize>().expect("a number"));
    let day = mood == "day";
    let mood = if day { Mood::Day } else { Mood::Evening };

    let start = Instant::now();
    let library = Library::load(&Files::new()).expect("models");
    println!("models read in {:?}", start.elapsed());
    let text = match &**world {
        "-" => String::new(),
        path => std::fs::read_to_string(path).expect("a world"),
    };
    let home = Home::read(&text, &library.catalog, 1).expect("a world");
    let rooms: BTreeMap<String, Room> = home
        .places
        .keys()
        .map(|id| (id.clone(), Room::new(&library, &home, id).expect("a room")))
        .collect();
    let looks: [Look; 3] =
        [Kind::Claudlet, Kind::Dot, Kind::Parcel].map(|kind| home.look(&library, kind));

    let mut live = Live::default();
    for text in guests.split(',').filter(|text| !text.is_empty()) {
        let next = guest(live.guests.len(), text, &live.guests);
        live.burns |= next.doing == Doing::Tend;
        live.guests.push(next);
    }

    let start = Instant::now();
    let surface = Surface::new().expect("a graphics card");
    let painter = Painter::new(surface.device(), surface.queue(), Surface::FORMAT, &library)
        .expect("shaders");
    println!("graphics card ready in {:?}", start.elapsed());
    let start = Instant::now();
    let view = View::new(&painter, &library, &rooms[place], mood, size, None).expect("a place");
    println!("light worked out in {:?}", start.elapsed());
    // On the colour of the editor.
    let under = [30., 32., 40.].map(|part: f32| part / 255.);
    let mut life = Life::default();
    let mut draw = |time: f32| {
        life.go_on(time, &live, &rooms);
        let (mut scene, _) = life.play(place, &rooms[place], &looks);
        view.add_moving(&mut scene, time, live.burns);
        let flame = life.flame(place);
        let picture = surface.picture(size, |encoder, texture| {
            view.draw(&painter, &scene, flame, under, encoder, texture);
        });
        picture.expect("a picture")
    };
    for time in times {
        let picture = draw(time.parse().expect("a number"));
        let name = if day { "day" } else { "evening" };
        let path = format!("{folder}/{place}-{name}-{time}.png");
        save(&picture, size, &path);
    }
    let start = Instant::now();
    for step in 0..100 {
        draw(100. + step as f32 * 0.05);
    }
    println!("100 more in {:?}", start.elapsed());
}
