use std::{
    collections::{HashMap, VecDeque},
    net::UdpSocket,
    time::{Duration, Instant},
};

use bevy::prelude::*;
use clap::Parser;
use shared::{
    deserialize, serialize, ClientMessage, InputCommand, PlayerId, PlayerState, ServerMessage,
    ShotEvent, Vec2 as NetVec2, WorldSnapshot, ARENA_HALF_HEIGHT, ARENA_HALF_WIDTH,
    DEFAULT_SERVER_ADDR, HITSCAN_RANGE, PLAYER_RADIUS,
};

#[derive(Debug, Parser)]
struct Args {
    #[arg(long, default_value = "Player")]
    name: String,
    #[arg(long, default_value = DEFAULT_SERVER_ADDR)]
    server: String,
}

#[derive(Resource)]
struct NetworkClient {
    socket: UdpSocket,
    player_id: Option<PlayerId>,
    input_sequence: u32,
    last_hello: Instant,
    last_snapshot: Option<WorldSnapshot>,
    shots: VecDeque<ShotVisual>,
}

#[derive(Debug, Clone)]
struct ShotVisual {
    event: ShotEvent,
    ttl: f32,
}

#[derive(Component)]
struct PlayerMarker(PlayerId);

#[derive(Component)]
struct ShotMarker;

#[derive(Component)]
struct HudText;

#[derive(Resource, Default)]
struct RenderedPlayers(HashMap<PlayerId, Entity>);

#[derive(Resource)]
struct PlayerName(String);

fn main() -> anyhow_free::Result<()> {
    let args = Args::parse();
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.connect(&args.server)?;
    socket.set_nonblocking(true)?;
    socket.send(&serialize(&ClientMessage::Hello {
        name: args.name.clone(),
    })?)?;

    App::new()
        .insert_resource(ClearColor(Color::srgb(0.05, 0.06, 0.07)))
        .insert_resource(NetworkClient {
            socket,
            player_id: None,
            input_sequence: 0,
            last_hello: Instant::now(),
            last_snapshot: None,
            shots: VecDeque::new(),
        })
        .insert_resource(PlayerName(args.name))
        .insert_resource(RenderedPlayers::default())
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Rust Shooter Client".into(),
                resolution: (960.0, 720.0).into(),
                ..default()
            }),
            ..default()
        }))
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                receive_network,
                send_input,
                render_snapshot,
                render_shots,
                update_hud,
            ),
        )
        .run();

    Ok(())
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2dBundle::default());
    commands.spawn(SpriteBundle {
        sprite: Sprite {
            color: Color::srgb(0.16, 0.17, 0.18),
            custom_size: Some(bevy::prelude::Vec2::new(
                ARENA_HALF_WIDTH * 2.0,
                ARENA_HALF_HEIGHT * 2.0,
            )),
            ..default()
        },
        ..default()
    });
    commands
        .spawn(
            TextBundle::from_section(
                "Connecting...",
                TextStyle {
                    font_size: 22.0,
                    color: Color::WHITE,
                    ..default()
                },
            )
            .with_style(Style {
                position_type: PositionType::Absolute,
                left: Val::Px(16.0),
                top: Val::Px(12.0),
                ..default()
            }),
        )
        .insert(HudText);
}

fn receive_network(mut network: ResMut<NetworkClient>, name: Res<PlayerName>) {
    let mut buffer = [0_u8; 1400];
    loop {
        let len = match network.socket.recv(&mut buffer) {
            Ok(len) => len,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => {
                eprintln!("network recv error: {error}");
                break;
            }
        };

        let Ok(message) = deserialize::<ServerMessage>(&buffer[..len]) else {
            continue;
        };

        match message {
            ServerMessage::Welcome { player_id, .. } => {
                network.player_id = Some(player_id);
                println!("connected as player {player_id}");
            }
            ServerMessage::ServerFull => {
                eprintln!("server is full");
            }
            ServerMessage::Snapshot(snapshot) => {
                for shot in &snapshot.shots {
                    network.shots.push_back(ShotVisual {
                        event: shot.clone(),
                        ttl: 0.12,
                    });
                }
                network.last_snapshot = Some(snapshot);
            }
            ServerMessage::PlayerDisconnected { player_id } => {
                println!("player {player_id} disconnected");
            }
        }
    }

    if network.player_id.is_none() && network.last_hello.elapsed() > Duration::from_secs(1) {
        if let Ok(bytes) = serialize(&ClientMessage::Hello {
            name: name.0.clone(),
        }) {
            let _ = network.socket.send(&bytes);
        }
        network.last_hello = Instant::now();
    }
}

fn send_input(
    mut network: ResMut<NetworkClient>,
    keyboard: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window>,
    camera_q: Query<(&Camera, &GlobalTransform)>,
) {
    if network.player_id.is_none() {
        return;
    }

    let mut movement = NetVec2::ZERO;
    if keyboard.pressed(KeyCode::KeyW) || keyboard.pressed(KeyCode::ArrowUp) {
        movement.y += 1.0;
    }
    if keyboard.pressed(KeyCode::KeyS) || keyboard.pressed(KeyCode::ArrowDown) {
        movement.y -= 1.0;
    }
    if keyboard.pressed(KeyCode::KeyA) || keyboard.pressed(KeyCode::ArrowLeft) {
        movement.x -= 1.0;
    }
    if keyboard.pressed(KeyCode::KeyD) || keyboard.pressed(KeyCode::ArrowRight) {
        movement.x += 1.0;
    }

    let aim =
        cursor_world_direction(&windows, &camera_q, &network).unwrap_or(NetVec2::new(1.0, 0.0));
    let shooting = keyboard.pressed(KeyCode::Space);

    network.input_sequence = network.input_sequence.wrapping_add(1);
    let input = InputCommand {
        sequence: network.input_sequence,
        movement: movement.normalized_or_zero(),
        aim,
        shooting,
    };

    if let Ok(bytes) = serialize(&ClientMessage::Input(input)) {
        let _ = network.socket.send(&bytes);
    }
}

fn cursor_world_direction(
    windows: &Query<&Window>,
    camera_q: &Query<(&Camera, &GlobalTransform)>,
    network: &NetworkClient,
) -> Option<NetVec2> {
    let player_id = network.player_id?;
    let snapshot = network.last_snapshot.as_ref()?;
    let player = snapshot
        .players
        .iter()
        .find(|player| player.id == player_id)?;
    let window = windows.get_single().ok()?;
    let cursor = window.cursor_position()?;
    let (camera, camera_transform) = camera_q.get_single().ok()?;
    let world_position = camera.viewport_to_world_2d(camera_transform, cursor)?;
    Some(
        NetVec2::new(
            world_position.x - player.position.x,
            world_position.y - player.position.y,
        )
        .normalized_or_zero(),
    )
}

fn render_snapshot(
    mut commands: Commands,
    network: Res<NetworkClient>,
    mut rendered: ResMut<RenderedPlayers>,
    mut player_q: Query<(&PlayerMarker, &mut Transform, &mut Sprite)>,
) {
    let Some(snapshot) = network.last_snapshot.as_ref() else {
        return;
    };

    for state in &snapshot.players {
        if !rendered.0.contains_key(&state.id) {
            let entity = commands
                .spawn(SpriteBundle {
                    sprite: Sprite {
                        color: player_color(
                            state.id,
                            network.player_id == Some(state.id),
                            state.alive,
                        ),
                        custom_size: Some(bevy::prelude::Vec2::splat(PLAYER_RADIUS * 2.0)),
                        ..default()
                    },
                    transform: Transform::from_xyz(state.position.x, state.position.y, 2.0),
                    ..default()
                })
                .insert(PlayerMarker(state.id))
                .id();
            rendered.0.insert(state.id, entity);
        }
    }

    for (marker, mut transform, mut sprite) in &mut player_q {
        if let Some(state) = snapshot.players.iter().find(|state| state.id == marker.0) {
            transform.translation.x = state.position.x;
            transform.translation.y = state.position.y;
            sprite.color = player_color(state.id, network.player_id == Some(state.id), state.alive);
            sprite.custom_size = Some(bevy::prelude::Vec2::splat(if state.alive {
                PLAYER_RADIUS * 2.0
            } else {
                PLAYER_RADIUS
            }));
        }
    }
}

fn render_shots(
    mut commands: Commands,
    time: Res<Time>,
    mut network: ResMut<NetworkClient>,
    shot_q: Query<Entity, With<ShotMarker>>,
) {
    for entity in &shot_q {
        commands.entity(entity).despawn();
    }

    for shot in &mut network.shots {
        shot.ttl -= time.delta_seconds();
    }
    while network.shots.front().is_some_and(|shot| shot.ttl <= 0.0) {
        network.shots.pop_front();
    }

    for shot in &network.shots {
        let start = shot.event.origin;
        let end = start + shot.event.direction * HITSCAN_RANGE.min(360.0);
        let midpoint = bevy::prelude::Vec2::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
        let length = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
        let angle = (end.y - start.y).atan2(end.x - start.x);
        commands
            .spawn(SpriteBundle {
                sprite: Sprite {
                    color: if shot.event.hit_player_id.is_some() {
                        Color::srgb(1.0, 0.32, 0.22)
                    } else {
                        Color::srgb(1.0, 0.88, 0.32)
                    },
                    custom_size: Some(bevy::prelude::Vec2::new(length, 4.0)),
                    ..default()
                },
                transform: Transform::from_xyz(midpoint.x, midpoint.y, 4.0)
                    .with_rotation(Quat::from_rotation_z(angle)),
                ..default()
            })
            .insert(ShotMarker);
    }
}

fn update_hud(network: Res<NetworkClient>, mut text_q: Query<&mut Text, With<HudText>>) {
    let Ok(mut text) = text_q.get_single_mut() else {
        return;
    };

    let Some(player_id) = network.player_id else {
        text.sections[0].value = "Connecting to 127.0.0.1:5000".into();
        return;
    };

    let Some(snapshot) = network.last_snapshot.as_ref() else {
        text.sections[0].value = format!("Player {player_id}: waiting for snapshot");
        return;
    };

    let mut lines = vec![format!(
        "You are Player {player_id}  |  WASD move  Mouse aim  Space shoot"
    )];
    for player in &snapshot.players {
        lines.push(player_line(player));
    }
    text.sections[0].value = lines.join("\n");
}

fn player_line(player: &PlayerState) -> String {
    if player.alive {
        format!("P{} {}: {} hp", player.id, player.name, player.health)
    } else {
        format!(
            "P{} {}: respawning {:.1}s",
            player.id,
            player.name,
            player.respawn_timer.max(0.0)
        )
    }
}

fn player_color(player_id: PlayerId, is_local: bool, alive: bool) -> Color {
    if !alive {
        return Color::srgba(0.55, 0.55, 0.55, 0.65);
    }
    match (player_id, is_local) {
        (_, true) => Color::srgb(0.28, 0.92, 0.56),
        (1, false) => Color::srgb(0.28, 0.58, 1.0),
        (2, false) => Color::srgb(1.0, 0.34, 0.42),
        _ => Color::srgb(0.92, 0.9, 0.82),
    }
}

mod anyhow_free {
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
}
