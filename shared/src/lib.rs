use serde::{Deserialize, Serialize};

pub const DEFAULT_SERVER_ADDR: &str = "127.0.0.1:5000";
pub const MAX_PLAYERS: usize = 2;
pub const SERVER_TICK_RATE: u64 = 60;
pub const SNAPSHOT_RATE: u64 = 30;
pub const ARENA_HALF_WIDTH: f32 = 420.0;
pub const ARENA_HALF_HEIGHT: f32 = 280.0;
pub const PLAYER_RADIUS: f32 = 16.0;
pub const PLAYER_SPEED: f32 = 230.0;
pub const PLAYER_MAX_HEALTH: i32 = 100;
pub const RESPAWN_SECONDS: f32 = 2.0;
pub const SHOT_COOLDOWN_SECONDS: f32 = 0.28;
pub const SHOT_DAMAGE: i32 = 34;
pub const HITSCAN_RANGE: f32 = 900.0;
pub const HITSCAN_HALF_WIDTH: f32 = 20.0;

pub type PlayerId = u8;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f32 {
        self.length_squared().sqrt()
    }

    pub fn length_squared(self) -> f32 {
        self.x * self.x + self.y * self.y
    }

    pub fn normalized_or_zero(self) -> Self {
        let length = self.length();
        if length <= f32::EPSILON {
            Self::ZERO
        } else {
            Self::new(self.x / length, self.y / length)
        }
    }

    pub fn clamp(self, min: Self, max: Self) -> Self {
        Self::new(self.x.clamp(min.x, max.x), self.y.clamp(min.y, max.y))
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y
    }
}

impl std::ops::Add for Vec2 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self::Output {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMessage {
    Hello { name: String },
    Input(InputCommand),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMessage {
    Welcome {
        player_id: PlayerId,
        tick_rate: u64,
        snapshot_rate: u64,
    },
    ServerFull,
    Snapshot(WorldSnapshot),
    PlayerDisconnected {
        player_id: PlayerId,
    },
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct InputCommand {
    pub sequence: u32,
    pub movement: Vec2,
    pub aim: Vec2,
    pub shooting: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerState {
    pub id: PlayerId,
    pub name: String,
    pub position: Vec2,
    pub velocity: Vec2,
    pub aim: Vec2,
    pub health: i32,
    pub alive: bool,
    pub respawn_timer: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShotEvent {
    pub shooter_id: PlayerId,
    pub origin: Vec2,
    pub direction: Vec2,
    pub hit_player_id: Option<PlayerId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub tick: u64,
    pub players: Vec<PlayerState>,
    pub shots: Vec<ShotEvent>,
}

pub fn spawn_position(player_id: PlayerId) -> Vec2 {
    match player_id {
        1 => Vec2::new(-180.0, 0.0),
        2 => Vec2::new(180.0, 0.0),
        _ => Vec2::ZERO,
    }
}

pub fn serialize<T: Serialize>(message: &T) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(message)
}

pub fn deserialize<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, bincode::Error> {
    bincode::deserialize(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_non_zero_vectors() {
        let normalized = Vec2::new(3.0, 4.0).normalized_or_zero();

        assert!((normalized.length() - 1.0).abs() < 0.0001);
        assert!((normalized.x - 0.6).abs() < 0.0001);
        assert!((normalized.y - 0.8).abs() < 0.0001);
    }

    #[test]
    fn zero_vector_normalizes_to_zero() {
        assert_eq!(Vec2::ZERO.normalized_or_zero(), Vec2::ZERO);
    }

    #[test]
    fn client_messages_round_trip_through_bincode() {
        let message = ClientMessage::Input(InputCommand {
            sequence: 42,
            movement: Vec2::new(1.0, 0.0),
            aim: Vec2::new(0.0, 1.0),
            shooting: true,
        });

        let bytes = serialize(&message).expect("message should serialize");
        let decoded = deserialize::<ClientMessage>(&bytes).expect("message should deserialize");

        match decoded {
            ClientMessage::Input(input) => {
                assert_eq!(input.sequence, 42);
                assert_eq!(input.movement, Vec2::new(1.0, 0.0));
                assert_eq!(input.aim, Vec2::new(0.0, 1.0));
                assert!(input.shooting);
            }
            ClientMessage::Hello { .. } => panic!("expected input message"),
        }
    }
}
