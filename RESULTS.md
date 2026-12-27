# Results: Pokemon Emerald and the Goku trilogy

Four Game Boy Advance games that went through this pipeline between 22 and 26 December 2026, on one Windows PC. All numbers and pictures come from the logs of those conversions. Nothing was
measured again for this page. The games themselves are not in this repository.

These conversions were made with the earlier Python version of the pipeline. The Rust program that is here now has not been timed on them.

## Side by side

| | Pokemon Emerald | The Legacy of Goku | The Legacy of Goku II | Buu's Fury |
|---|---|---|---|---|
| Converted from | C source code | only the ROM | only the ROM | only the ROM |
| Code written by | local AI models, and the pipeline itself | the pipeline itself | the pipeline itself | the pipeline itself |
| Cards done | 3,942 of 3,942 | 429 of 429 | 921 of 921 | 964 of 964 |
| of these, code | 1,513 | 32 | 81 | 174 |
| of these, data | 2,429 | 397 | 840 | 790 |
| Functions that passed the comparison | 21,588 | 732 | 2,129 | 4,154 |
| Lines of Rust in the project, with the console and the tables | 1,100,986 | 68,318 | 181,075 | 382,964 |

"Passed" means: for the inputs that were tried, the Rust function did the same as the original. It does not mean that every path in every function was reached, or that the whole game was played.

## Time for the conversion

| | Pokemon Emerald | The Legacy of Goku | The Legacy of Goku II | Buu's Fury |
|---|---|---|---|---|
| Automatic runs (`rom2rust run`) | 16.6 hours in 47 runs | 16 min 48 s in several runs | 6 min 3 s in one run | 12 min 16 s in one run |
| Functions for each minute of these runs | about 22 | about 44 | about 352 | about 339 |

Read this with care, it is not a fair race:

- **Emerald** was first, while the pipeline was still being built. Local AI models wrote much of its code, and that takes most of the time. Some cards were done outside the automatic runs, so its
  real time was longer than 16.6 hours. From the first card in the log to the last automatic run it was a little over two days.
- **The Goku games** came later and needed no model: the pipeline turned the machine code into Rust by itself.
- **The Legacy of Goku** is the smallest, but took longer than the second game because its cards ran several times while the pipeline learned new things. The run in its log did all 32 code cards in 2.7 minutes.
- Cutting the ROM into cards (`split`) is not in these times. For The Legacy of Goku it took 5 min 25 s in all. For the other two it was not recorded.
- **Buu's Fury** had an earlier, unfinished conversion. The numbers here are those of the second one, from the beginning.

## Speed of the finished games

There is little here, because the original and the ports were never timed against each other in the same way.

| Game | What the logs and notes say |
|---|---|
| Pokemon Emerald | 1.70 ms for each picture on the PC, over 6,000 pictures at speeds from x1 to x10. A display with 60 pictures a second leaves 16.7 ms for each |
| The Legacy of Goku II | Loads a little faster than the original: scenes start up to about 20 frames earlier, a third of a second |
| The Legacy of Goku | Loads faster than the original. No number was written down |
| Buu's Fury | Not measured |

## How close they are

| Game | What was compared as a whole |
|---|---|
| Pokemon Emerald | 11,920 of 12,000 pictures are the same as in the original (99.3%). 24 random games of 30,000 frames ended without a crash. The test of every event still found one crash without an explanation |
| The Legacy of Goku II | Played from power-on to the first save, and won and lost the first boss. The rest of the story was not played |
| The Legacy of Goku | 99 to 100% the same pictures in the first 3,000 frames. Only played around Kame House |
| Buu's Fury | Nothing beyond the first two minutes is written down |

## Card maps

Each square is one card, a small piece of the game. Green means: done, and it matches the original.

### Pokemon Emerald

![Card map of Pokemon Emerald: all 3,942 cards are done](results/emerald-map.png)

Not in the map: 738 cards that only hold types, and 1,825 data cards that this version of the game does not use.

### The Legacy of Goku

![Card map of The Legacy of Goku: all 429 cards are done](results/legacy-of-goku-map.png)

### The Legacy of Goku II

![Card map of The Legacy of Goku II: all 921 cards are done](results/legacy-of-goku-2-map.png)

### Buu's Fury

![Card map of Buu's Fury: all 964 cards are done](results/buus-fury-map.png)

## Flame maps: where the time and the data went

Each block lies below what started it. The wider it is, the more it took. Every picture has three parts: seconds, data read and written, and data on the drive.

| | Pokemon Emerald | The Legacy of Goku | The Legacy of Goku II | Buu's Fury |
|---|---|---|---|---|
| Time in the map | 52 min 57 s | 24 min 0 s | 6 min 11 s | 16 min 4 s |
| Read and written | 20.4 GB | 45.5 GB | 25.3 GB | 50.0 GB |
| On the drive | 27.6 GB | 287 MB | 531 MB | 1.03 GB |

**Emerald's map does not show its conversion.** The pipeline began to record these maps on 25 December, when Emerald's cards were already done. Its map shows the testing of the whole game
afterwards. Nearly all of its 27.6 GB are builds, which Cargo can make again. The maps of the Goku games do show their conversion.

### Pokemon Emerald

![Flame maps of Pokemon Emerald](results/emerald-flame.png)

### The Legacy of Goku

![Flame maps of The Legacy of Goku](results/legacy-of-goku-flame.png)

### The Legacy of Goku II

![Flame maps of The Legacy of Goku II](results/legacy-of-goku-2-flame.png)

### Buu's Fury

![Flame maps of Buu's Fury](results/buus-fury-flame.png)

Your own projects get the same maps in `PROGRESS.html` in the work folder. There you can point at every square and click every block.
