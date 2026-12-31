words: sound, audio, music, PlaySound, SpatialSound, AudioListener, wav, noise, voice
# Sound

Sounds are WAV files, 16-bit PCM, mono or stereo, in `assets/`. The path is a literal, relative to the module. Use only the files that the pack lists: never invent one. Without a file, answer with a tween or particles.

```text
screen : Window { eye : Camera3d { AudioListener } }
radio : Cube { SpatialSound: {clip: "assets/song.wav", loop: true, gain_db: -6} }
on Collected(e) as Chime { emit PlaySound {"assets/coin.wav"}; }
```

- `PlaySound` is heard everywhere, `SpatialSound` comes from its entity.
- One event, one sound: emit it in one handler only, or it plays twice.
- `if let s = radio[SpatialSound] { s.gain_db = -20; }` changes a sound that plays.
