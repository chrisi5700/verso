# The models of Vers

Every piece of furniture, garment, building and work of art is a `.glb` file of
its own. Blender opens and exports them (File > Import and Export > glTF), and
Verso shows them as well.

| Folder | What is in it |
| --- | --- |
| `items/` | Furniture and garden |
| `wear/` | Clothes |
| `places/` | Buildings |
| `art/` | What pull requests become |
| `cast/` | Claudlet, Dot, their faces, tools and signs |

`catalog.toml` says what each of them is called, costs and how much room it
takes. Its `id` is the name of the file.

## Change a model

1. Open the file in Blender, change it, and export over it as glTF Binary with
   "+Y Up" and "Apply Modifiers".
2. Look at it. Started like this, Verso shows models, `catalog.toml` and the
   shaders (`../shaders`) again as soon as they are saved, without being built
   or started again:

       VERSO_VERS=crates/verso-vers cargo run --release

   If there is a mistake in one, it says so and goes on with what it had. What
   a shader is given comes from the code, so new inputs need a build.

   This one only saves a picture of each model, as in the shop:

       cargo run -p verso-vers --example picture -- out previews

   Or a large one of a single item:

       cargo run -p verso-vers --example picture -- out preview chair

   And this one shows a place with somebody who reads, after 20 seconds:

       cargo run -p verso-vers --example picture -- out - house evening 1400x1000 claude:read 20

3. `cargo test -p verso-vers` checks that everything has a model and keeps to
   its tiles.

## Add one

Save the file in its folder and add an entry to `catalog.toml`. Those that are
there show how. It is in the shop at once, with an icon for each use that its
marks have. An `about` is only needed for what these do not say. Without a `price` it cannot be
bought, which is for what one gets for an achievement (`EARNED` in
`crates/verso/src/vers/collect.rs`).

Do not change an `id` later, as worlds that people have saved name it. New works
of art are only given to new pull requests.

## How models are made

- Sizes as in Blender, with Z up. A tile is 0.5 wide. A Claudlet is about 0.6
  tall.
- The middle of the tiles that it takes is at 0, and the floor at height 0. The
  **front looks along +Y**. Only what is meant to be seen from the back needs a
  back, as the camera looks from the front.
- What is on a **wall** has the wall at y = -0.25, and its height as on the wall.
- Each material has one plain colour. Pictures as textures are not read. What
  has an emission colour shines, and its strength says how much.
- The faces have to look outwards. Flat shading suits most of it.

### What moves

The first word of the name of an object says how it moves, around its own
origin, such as `swing-pendulum`:

| Name | |
| --- | --- |
| `swing` | From side to side |
| `spin` | Around itself |
| `bob` | Up and down |
| `circle` | Around the middle of the item |
| `burn` | Flickers, and is only there while the queue runs something |

### Marks

An Empty marks a place. Its X axis is the direction in which somebody looks.

| Name | |
| --- | --- |
| `use-think`, `use-read`, `use-edit`, `use-write`, `use-command` | Where an agent does this |
| `use-tend` | Where somebody looks after the fire |
| `use-queue` | A seat for those who wait, `use-queue.2` the next |
| `use-rest` | Where one sleeps who has reached a limit |
| `use-idle` | For those who have nothing to do |
| `fire`, `smoke` | Where the light of the fire is, and where smoke rises |
| `lamp`, `bulb` | A strong and a weak light |
| `blanket` | Where the blanket lies over somebody in bed |
| `door` | Where everybody comes in. Only in places |

Somebody has to get to each of these from the door, or the item cannot be put
there. Leave room for them in `size`.

### Clothes

Those who wear them look along +X. For the `slot` `head` the top of the head is
at 0. For `face`, `neck` and `body` it is the point between the feet of a
Claudlet, and the middle of a Dot. An object
`for-claudlet` or `for-dot` is only worn by that one. What is in neither is worn
by both.
