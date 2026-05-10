use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    thread,
    time::{Duration, Instant},
};

use clap::Parser;
use shared::{
    deserialize, serialize, spawn_position, ClientMessage, InputCommand, PlayerId, PlayerState,
    ServerMessage, ShotEvent, Vec2, WorldSnapshot, ARENA_HALF_HEIGHT, ARENA_HALF_WIDTH,
    DEFAULT_SERVER_ADDR, HITSCAN_HALF_WIDTH, HITSCAN_RANGE, MAX_PLAYERS, PLAYER_MAX_HEALTH,
    PLAYER_RADIUS, PLAYER_SPEED, RESPAWN_SECONDS, SERVER_TICK_RATE, SHOT_COOLDOWN_SECONDS,
    SHOT_DAMAGE, SNAPSHOT_RATE,
};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Parser)]
struct Args {
    #[arg(long, default_value = DEFAULT_SERVER_ADDR)]
    bind: String,
}

#[derive(Debug)]
struct ClientSlot {
    player_id: PlayerId,
    last_seen: Instant,
}

#[derive(Debug)]
struct PlayerRuntime {
    state: PlayerState,
    input: InputCommand,
    shot_cooldown: f32,
}

fn main() -> anyhow_free::Result<()> {
    let args = Args::parse();
    let socket = UdpSocket::bind(&args.bind)?;
    socket.set_nonblocking(true)?;

    println!("server listening on {}", socket.local_addr()?);

    let mut clients: HashMap<SocketAddr, ClientSlot> = HashMap::new();
    let mut players: HashMap<PlayerId, PlayerRuntime> = HashMap::new();
    let tick_delta = Duration::from_secs_f64(1.0 / SERVER_TICK_RATE as f64);
    let snapshot_interval_ticks = (SERVER_TICK_RATE / SNAPSHOT_RATE).max(1);
    let mut tick = 0_u64;
    let mut pending_shots = Vec::new();
    let mut next_tick = Instant::now();

    loop {
        receive_packets(&socket, &mut clients, &mut players)?;
        disconnect_stale_clients(&socket, &mut clients, &mut players)?;

        simulate(&mut players, &mut pending_shots, tick_delta.as_secs_f32());

        if tick % snapshot_interval_ticks == 0 {
            let snapshot = WorldSnapshot {
                tick,
                players: players
                    .values()
                    .map(|player| player.state.clone())
                    .collect(),
                shots: std::mem::take(&mut pending_shots),
            };
            broadcast(&socket, clients.keys(), &ServerMessage::Snapshot(snapshot))?;
        }

        tick = tick.wrapping_add(1);
        next_tick += tick_delta;
        let now = Instant::now();
        if next_tick > now {
            thread::sleep(next_tick - now);
        } else {
            next_tick = now;
        }
    }
}

fn receive_packets(
    socket: &UdpSocket,
    clients: &mut HashMap<SocketAddr, ClientSlot>,
    players: &mut HashMap<PlayerId, PlayerRuntime>,
) -> anyhow_free::Result<()> {
    let mut buffer = [0_u8; 1400];

    loop {
        let (len, addr) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error.into()),
        };

        let Ok(message) = deserialize::<ClientMessage>(&buffer[..len]) else {
            continue;
        };

        match message {
            ClientMessage::Hello { name } => {
                if let Some(slot) = clients.get_mut(&addr) {
                    slot.last_seen = Instant::now();
                    continue;
                }

                if clients.len() >= MAX_PLAYERS {
                    send(socket, addr, &ServerMessage::ServerFull)?;
                    continue;
                }

                let Some(player_id) = next_open_player_id(players) else {
                    send(socket, addr, &ServerMessage::ServerFull)?;
                    continue;
                };

                clients.insert(
                    addr,
                    ClientSlot {
                        player_id,
                        last_seen: Instant::now(),
                    },
                );
                players.insert(player_id, new_player(player_id, name));
                send(
                    socket,
                    addr,
                    &ServerMessage::Welcome {
                        player_id,
                        tick_rate: SERVER_TICK_RATE,
                        snapshot_rate: SNAPSHOT_RATE,
                    },
                )?;
                println!("player {player_id} connected from {addr}");
            }
            ClientMessage::Input(input) => {
                if let Some(slot) = clients.get_mut(&addr) {
                    slot.last_seen = Instant::now();
                    if let Some(player) = players.get_mut(&slot.player_id) {
                        player.input = InputCommand {
                            movement: input.movement.normalized_or_zero(),
                            aim: input.aim.normalized_or_zero(),
                            ..input
                        };
                    }
                }
            }
        }
    }

    Ok(())
}

fn next_open_player_id(players: &HashMap<PlayerId, PlayerRuntime>) -> Option<PlayerId> {
    (1..=MAX_PLAYERS as PlayerId).find(|player_id| !players.contains_key(player_id))
}

fn disconnect_stale_clients(
    socket: &UdpSocket,
    clients: &mut HashMap<SocketAddr, ClientSlot>,
    players: &mut HashMap<PlayerId, PlayerRuntime>,
) -> anyhow_free::Result<()> {
    let now = Instant::now();
    let stale_clients: Vec<(SocketAddr, PlayerId)> = clients
        .iter()
        .filter_map(|(addr, slot)| {
            (now.duration_since(slot.last_seen) > CLIENT_TIMEOUT).then_some((*addr, slot.player_id))
        })
        .collect();

    for (addr, player_id) in stale_clients {
        clients.remove(&addr);
        players.remove(&player_id);
        broadcast(
            socket,
            clients.keys(),
            &ServerMessage::PlayerDisconnected { player_id },
        )?;
        println!("player {player_id} disconnected after timeout");
    }

    Ok(())
}

fn new_player(player_id: PlayerId, name: String) -> PlayerRuntime {
    PlayerRuntime {
        state: PlayerState {
            id: player_id,
            name,
            position: spawn_position(player_id),
            velocity: Vec2::ZERO,
            aim: Vec2::new(1.0, 0.0),
            health: PLAYER_MAX_HEALTH,
            alive: true,
            respawn_timer: 0.0,
        },
        input: InputCommand::default(),
        shot_cooldown: 0.0,
    }
}

fn simulate(players: &mut HashMap<PlayerId, PlayerRuntime>, shots: &mut Vec<ShotEvent>, dt: f32) {
    for player in players.values_mut() {
        player.shot_cooldown = (player.shot_cooldown - dt).max(0.0);

        if !player.state.alive {
            player.state.respawn_timer -= dt;
            if player.state.respawn_timer <= 0.0 {
                player.state.position = spawn_position(player.state.id);
                player.state.velocity = Vec2::ZERO;
                player.state.health = PLAYER_MAX_HEALTH;
                player.state.alive = true;
            }
            continue;
        }

        let movement = player.input.movement.normalized_or_zero();
        player.state.velocity = movement * PLAYER_SPEED;
        player.state.position = (player.state.position + player.state.velocity * dt).clamp(
            Vec2::new(
                -ARENA_HALF_WIDTH + PLAYER_RADIUS,
                -ARENA_HALF_HEIGHT + PLAYER_RADIUS,
            ),
            Vec2::new(
                ARENA_HALF_WIDTH - PLAYER_RADIUS,
                ARENA_HALF_HEIGHT - PLAYER_RADIUS,
            ),
        );

        if player.input.aim.length_squared() > 0.01 {
            player.state.aim = player.input.aim.normalized_or_zero();
        }
    }

    let shooter_ids: Vec<PlayerId> = players.keys().copied().collect();
    for shooter_id in shooter_ids {
        let Some(shooter) = players.get(&shooter_id) else {
            continue;
        };
        if !shooter.state.alive || !shooter.input.shooting || shooter.shot_cooldown > 0.0 {
            continue;
        }

        let origin = shooter.state.position;
        let direction = shooter.state.aim.normalized_or_zero();
        let hit_player_id = find_hitscan_hit(players, shooter_id, origin, direction);

        if let Some(shooter) = players.get_mut(&shooter_id) {
            shooter.shot_cooldown = SHOT_COOLDOWN_SECONDS;
        }

        if let Some(hit_id) = hit_player_id {
            if let Some(hit_player) = players.get_mut(&hit_id) {
                hit_player.state.health -= SHOT_DAMAGE;
                if hit_player.state.health <= 0 {
                    hit_player.state.health = 0;
                    hit_player.state.alive = false;
                    hit_player.state.respawn_timer = RESPAWN_SECONDS;
                    hit_player.state.velocity = Vec2::ZERO;
                }
            }
        }

        shots.push(ShotEvent {
            shooter_id,
            origin,
            direction,
            hit_player_id,
        });
    }
}

fn find_hitscan_hit(
    players: &HashMap<PlayerId, PlayerRuntime>,
    shooter_id: PlayerId,
    origin: Vec2,
    direction: Vec2,
) -> Option<PlayerId> {
    let mut best_hit = None;
    let mut best_distance = HITSCAN_RANGE;

    for (&player_id, player) in players {
        if player_id == shooter_id || !player.state.alive {
            continue;
        }

        let to_target = player.state.position - origin;
        let forward_distance = to_target.dot(direction);
        if !(0.0..=HITSCAN_RANGE).contains(&forward_distance) {
            continue;
        }

        let closest = origin + direction * forward_distance;
        let miss_distance = (player.state.position - closest).length();
        if miss_distance <= PLAYER_RADIUS + HITSCAN_HALF_WIDTH && forward_distance < best_distance {
            best_distance = forward_distance;
            best_hit = Some(player_id);
        }
    }

    best_hit
}

fn broadcast<'a>(
    socket: &UdpSocket,
    clients: impl Iterator<Item = &'a SocketAddr>,
    message: &ServerMessage,
) -> anyhow_free::Result<()> {
    for addr in clients {
        send(socket, *addr, message)?;
    }
    Ok(())
}

fn send(socket: &UdpSocket, addr: SocketAddr, message: &ServerMessage) -> anyhow_free::Result<()> {
    let bytes = serialize(message)?;
    socket.send_to(&bytes, addr)?;
    Ok(())
}

mod anyhow_free {
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
}
