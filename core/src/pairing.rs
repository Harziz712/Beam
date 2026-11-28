//! Pairing confirmation words.
//!
//! Both devices hash their two public keys (sorted, so order doesn't matter) and
//! turn the first 4 bytes into 4 words. If a third device sits in the middle, the
//! keys differ and so do the words, which the user sees on both screens.

use crate::sha256::Sha256;

/// 256 short, distinct, easy-to-read words. Index = one byte.
pub const WORDS: [&str; 256] = [
    "acid", "acorn", "actor", "agent", "alarm", "album", "alley", "amber", "angle", "ankle",
    "apple", "apron", "arena", "arrow", "atlas", "attic", "audio", "award", "bacon", "badge",
    "baker", "bamboo", "banjo", "barrel", "basil", "basket", "beach", "beard", "bell", "bench",
    "berry", "bike", "bird", "blade", "blanket", "bloom", "board", "boat", "bonus", "boot",
    "bottle", "bowl", "brain", "brick", "bridge", "brush", "bucket", "bugle", "cabin", "cable",
    "cactus", "camel", "camera", "candle", "canoe", "canvas", "carpet", "carrot", "castle", "cedar",
    "chain", "chalk", "cheese", "cherry", "chess", "chief", "circle", "clay", "cliff", "clock",
    "cloud", "clover", "coach", "coast", "cobra", "cocoa", "comet", "coral", "cotton", "crane",
    "crayon", "creek", "cricket", "crown", "cube", "cycle", "daisy", "dance", "delta", "desert",
    "diamond", "dinner", "dock", "dolphin", "donkey", "dragon", "drum", "eagle", "earth", "echo",
    "engine", "falcon", "feather", "fence", "fern", "ferry", "fiddle", "field", "flame", "flute",
    "forest", "fossil", "fountain", "fox", "frost", "garden", "garlic", "gecko", "giant", "ginger",
    "glacier", "globe", "goose", "grape", "gravel", "guitar", "hammer", "harbor", "hawk", "hazel",
    "helmet", "hero", "honey", "horizon", "horse", "igloo", "island", "ivory", "jacket", "jaguar",
    "jasmine", "jelly", "jewel", "jungle", "kayak", "kettle", "kiwi", "koala", "ladder", "lagoon",
    "lake", "lantern", "lemon", "lily", "lion", "lizard", "lobster", "lotus", "magnet", "mango",
    "maple", "marble", "meadow", "melon", "mirror", "mobile", "monkey", "moon", "mosaic", "motor",
    "mountain", "mushroom", "needle", "nest", "noodle", "nutmeg", "oasis", "ocean", "olive", "onion",
    "orange", "orbit", "orchid", "otter", "owl", "oyster", "paddle", "palace", "panda", "paper",
    "parrot", "peach", "pearl", "pebble", "pencil", "pepper", "piano", "pigeon", "pillow", "pilot",
    "planet", "plum", "pocket", "pony", "potato", "prism", "pumpkin", "puzzle", "quartz", "rabbit",
    "radar", "radio", "rain", "raven", "reef", "ribbon", "river", "robot", "rocket", "rose",
    "ruby", "saddle", "salmon", "sand", "saturn", "scarf", "shadow", "shell", "silver", "sky",
    "snail", "snow", "spark", "spider", "spoon", "star", "stone", "sugar", "sunny", "swan",
    "table", "tiger", "tomato", "torch", "tulip", "turtle", "umbrella", "valley", "violin", "wagon",
    "walnut", "whale", "willow", "window", "yogurt", "zebra",
];

/// Four confirmation words for a pair of public keys (or key fingerprints).
pub fn confirmation_words(key_a: &[u8], key_b: &[u8]) -> [&'static str; 4] {
    let (lo, hi) = if key_a <= key_b { (key_a, key_b) } else { (key_b, key_a) };
    let mut h = Sha256::new();
    h.update(b"beam-pairing-v1");
    h.update(&(lo.len() as u32).to_be_bytes());
    h.update(lo);
    h.update(&(hi.len() as u32).to_be_bytes());
    h.update(hi);
    let d = h.finalize();
    [WORDS[d[0] as usize], WORDS[d[1] as usize], WORDS[d[2] as usize], WORDS[d[3] as usize]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn word_list_is_unique() {
        let set: HashSet<_> = WORDS.iter().collect();
        assert_eq!(set.len(), 256);
    }

    #[test]
    fn same_words_on_both_sides_and_different_for_other_keys() {
        let phone = b"phone-public-key";
        let pc = b"pc-public-key";
        assert_eq!(confirmation_words(phone, pc), confirmation_words(pc, phone));
        assert_ne!(confirmation_words(phone, pc), confirmation_words(b"attacker-key", pc));
    }
}
