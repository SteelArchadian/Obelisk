# Obelisk for AI assistants

Obelisk manages the user's Minecraft modpacks (Prism instances) and runs a test bench of throwaway copies for you. Games
run outside your sandbox at normal speed, muted, with the window off-screen. The user's own pack ("play") is never
launched: you can read it, and change its mods (each change takes a safety backup first). The main pack, Odyssey, works
the same way as copy "odyssey" (mods, mod_add, mod_set, mod_update, logs, copy_pack source). Every test runs in a copy.

## Rules
- Make a test copy with copy_pack {from: "odyssey", to: "<name>"}; list copies with copies.
- Launches share one bench lock and queue. Comparisons (perf, a GC A/B, or ab: true for before/after) take the bench
  alone: they wait until the user has been away for 10 minutes and end "invalid" if they come back. Other runs whose
  result is a number (fps, Lightning captures) share the PC with at most one other game. Hold <=120 s for every run; a non-perf run is killed 120 s after reaching the world, a perf run 600 s after starting (split longer work into several runs);
  a run is killed as "overtime" at 240 s + hold.
- Mod changes (mod_set, mod_add, mod_install, mod_update) wait for that instance's game to close.
- Use wait (it blocks) rather than polling status. End runs with kill when no save is needed.

## Simulations: script a situation
game_test {copy, owner, purpose, preset, steps} launches, waits for the world, runs the steps, quits normally (saving)
and returns load stages, per-phase resources, each step's result, log errors by mod and the profiler summary.
background: true returns the job at once; read it with game {op: result}.

- preset "scene": a flat grass world (border 2048, so its wall never shows in a shot), creative, frozen at noon; steps start once the terrain is drawn. About as
  fast as the pack can load.
- preset "basic": visit four structures. "stress": chests, mobs, hop, flyover. "dyno": Block Dyno's heavy plan.
- Your own world: test_world {layers [{block,height}], terrain flat|normal, border (a wall within render distance shows as cyan stripes in shots), platform, spawn, game_mode,
  setup [commands], events [{at,every,command}]}, or world / new_world. Test worlds are frozen at noon unless setup
  sets the time or the daylight cycle, or night: true.

Photo world: every visual run (scene, or any shot, punch, record, track, frame, look_at or summon step) first freezes
the time (noon) and weather, stops mob spawning, removes hostile mobs within 96 blocks and makes the player unkillable
(hidden resistance, water breathing, fire resistance, saturation), before your steps. Options: time "morning" (sun in
the east, shadows fall west) | "noon" (short shadows) | "afternoon" | "evening" (sun in the west, shadows fall east) |
"night" (adds night vision) | ticks | "cycle" (left running); spawning: true; protect: false; photo_world: false.
For shadow or lighting tests pick the time so the shadows fall toward the camera's side you want, then frame.
Tests run with shaders off unless you pass shaders: true; without shaders blocks cast no shadows at all.
A scene, or any run with shot, punch or record steps, also turns off for that run the mods that move the camera or slow
the window on their own (AFK and respawn cinematics, teleport fly-ins, Dynamic FPS) and hides chat.

Steps, in order, as granular as you need:
- {cmd: "<any command>"} runs as the player (op level). {tp: [x,y,z,(yaw,pitch)]}. {wait: seconds} (fractions work).
- {summon: {mob: "zombie", ai: false, knockback: false, nbt: "..."}}: in front of the player, facing the camera, then
  framed (as frame below: whole mob, from the front, filling half the picture; frame: {angle, fill, elevation} tunes,
  frame: false or a distance keeps the player put). No AI, no knockback, never catches fire (burn: true to allow) by
  default, so it stays in frame. The camera then tracks it (follow, anchor as below; track: false to skip).
- {frame: <subject>, or {subject keys, angle, fill, elevation, distance}}: moves the camera to where the subject
  photographs well: all of it in view, filling fill (0.6) of the picture, from angle (front = a mob's face, default
  for mobs | back | left | right | three-quarter | degrees | keep = the side you're on, default for blocks), elevation
  degrees above (12). Subject: "zombie" (nearest), "last" (newest summon), [x,y,z] (that block and everything joined
  to it at or above it: a tree, a house; give its bottom block), or {mob|tag|uuid|pos|box: [x1,y1,z1,x2,y2,z2]}.
  Hovers there (creative) and keeps the camera on it. Use this, not tp + raw yaw/pitch, for any photo of a thing.
- {look_at: [x,y,z] | "zombie" | "last" | {pos|at|mob|tag|uuid}}: turn the camera to it without moving; it
  and a tp with yaw/pitch end any tracking.
- {track: "last" | false | "zombie" | {mob|tag|uuid|pos: [x,y,z], follow: blocks, height, anchor: "eyes"|"center"}}:
  the camera turns to the target every frame (first person or back view), through shots, punches and records; with
  follow the player glides to stay that far away (level with it; height = eye height above its feet). "last" = newest summon.
  While tracking, every shot first checks the target is really in the picture (waits up to 0.6 s for the camera)
  and its result has frame {inFrame, centerOnScreen, cornersOnScreenPct, screenSharePct, occluded, distance,
  screenX/Y %}; a missed shot gets warning "not in shot: ...". Judge only shots with inFrame true.
- {camera: "first" | "back" | "front"} (or {camera: {view}}): the view for every later shot, punch and record
  (back = behind the player, front = facing it); held through the run, each shot result reports its view.
- {punch: {times: 5, every: 1.0, shots: [0.5, 0.75, 1.75], label: "z"}}: real player punches (swing, attack,
  cooldown); screenshots at those offsets after each punch. Each reports what was hit and its health.
- Player actions, done as the game does them for a real player (same calls, swing, reach, tool speed; mods react):
  {where: true}: position, block, eye, yaw/pitch, facing, standing on, mode, reach, slot, holding, hotbar, and what
  the crosshair is on (block pos/face/id or mob). {around: {radius: 1-8}}: blocks near the player, nearest first,
  with pos, rel (offset from the player), distance, reach and per-id counts; {around: "oak_log"} or
  {around: {find: ["stone", "#minecraft:logs"], radius: up to 24}} finds the nearest. {aim: [x,y,z]} | {aim: {at:
  [x,y,z]} | {mob|tag|uuid}}: turn to it. {hit: [x,y,z]} | {hit: {mob|tag|uuid}} | {hit: {}} (crosshair): one punch.
  {break: [x,y,z]} | {break: {pos, seconds: 10}}: hold attack until it breaks (reports time and tool).
  {hold: "diamond_pickaxe"} | {hold: {item, slot, count}}: picks it from the hotbar or puts it in hand.
  {place: {pos, item?, face?}}: right-click against a neighbouring block. {replace: {pos, item}}: break then place.
  {use: {pos | mob|tag|uuid | none, ticks}}: right click (open, eat, draw a bow; ticks holds it).
  {key: "jump"} | {key: {key: "sneak" or any binding name incl. mods', ticks: 40}} press/hold a key binding;
  {key: {list: true}} lists bindings. {walk: [x,z]} | {walk: {to, sprint, seconds}}: walks there with the movement
  keys, jumping steps. Out of reach = error with the distance: tp or walk closer. Each action under 25 s.
  While an action steers, the camera tracker lets go. Raw keys, GUI clicks and menus: use the bridge step.
- {shots: {at: [x,y,z], dist: 6, height: 1.8, front: "s"|"n"|"e"|"w", poses: [front, left45, right45, top, close],
  label}}: a fixed look-check: the camera at each pose round the subject (at = its feet, height = its size in blocks;
  every pose aims at its middle; also left, right, back), a shot <label>-<pose> at each.
  Same args give the same pictures every run, so before/after compare. Use it for any looks check (3+ angles).
- Day unless night is the point: a visual run that sets night (time "night", or a time set command) without
  why_night: "<reason>" gets a warning in its result.
- {shot: "label"}: a screenshot now, HUD and hand hidden (F1); {shot: {name: "label", hud: true}} keeps the HUD.
  Shots land in <copy>/screenshots/obt-<run>-<label>.png; the same labels in two runs give comparable pictures.
  Shots are first person unless a camera step chose another view. Visual runs (scenes, shots, punches, records) use
  render distance 12; pass options {renderDistance: N} to size it to the job (nearby 6-10, far 10-18). Plain tests: 2.
  Good shot (default on every shot): first waits until the world is joined, no screen is open and nearby chunks are
  drawn (ready: seconds, default 20), then judges the picture and retakes it (tries, default 3, 1 s apart) when it is
  blank, near one flat colour, all black or all sky. Scene check: minFill (0-1, share that must be neither sky nor
  black, default 0.06), expect {block: [ids]} (one within 24 blocks) or expect {target: true} (tracked target in
  frame). Result "good": {ok, why, tries, retried, frame stats}; a frame that never passes is renamed
  obt-<run>-<label>-rejected.png and the shot gets a warning. Never judge a rejected shot. Opt out: good: false
  (e.g. underwater or deliberately empty shots).
  Also rejected at once (no retry): a dead player, a camera underwater or in lava, and, unless a target is tracked or
  allowPitch: true, a camera pointing at the ground or sky (pitch past 60): frame or look_at the subject first. Punch shots and the title shot are judged but not delayed or retried.
- {record: {seconds: 10, label: "x"}} (max 30): watches every frame and reports what you would otherwise have to stare
  at: flicker (spots that change for one frame and snap back), sudden colour or brightness jumps, stutters, and how
  often each part of the screen really updates (an animation stepping at 12/s while the game draws 60). Frames
  before/during/after the first events are saved as PNGs (obr-*.png); per-frame numbers in .obelisk/record-*.csv.
  Hold the camera still (and use a scene) so only the thing under test moves, or give during: [steps] (fly, tp,
  cmd...) to record while those run, for artifacts that only show in motion; flicker is still found while moving
  (motion never snaps back), update rates then mean less.
- {sample: seconds}: fps, 1% low, mspt over that time. {query: true}: fps, mspt, heap, chunks, entities, player.
- {settle: max_seconds}: until the player has stayed put for 2 s (scene does this first).
- {wait_chunks: seconds}, {fly: {path, seconds}}, {locate: [structures]}, {visit}, {hop}, {flyover}, {mobs}, {chests}.
- {assert: {field, min|max|equals}} checks the previous step's result.
While a game runs: game {op: query|cmd|scenario|quit|stop}; heap for histograms, dumps and thread stacks.

## Find the mod behind a behaviour (bisect, "Thanos")
bisect {copy, action: start, run: <game_test args>, keep: [file prefixes never disabled]}: each round runs your
scenario with half the suspects disabled for that run only (mods that others require stay on). Look at the result and
shots, then bisect {copy, action: answer, present: true|false}. About log2(mods) rounds to one culprit. Also retry,
status, stop.

## Tests, profiling and packs
- launch: full control of one run (jvm properties, mods on/off for the run, configs, options, Java 21/25, GC, JFR,
  hooks, camera, perf). gate: full-pack gate with a candidate jar.
- lightning, timeline, screenshots, reports, diagnose (crash cause and the mods at fault), log (grep, tail).
- mods, updates, mod_update, mod_install (Modrinth or CurseForge, with dependencies), mod_add, mod_set.
- release_submit / release_status / release_promote / release_pack: ship a mod build to the packs, gated, with
  automatic rollback on a crash naming it.
- app_commands / app: run anything the Obelisk window can do. Ask the user before anything big or hard to undo.
- errors: what Obelisk itself hit.
