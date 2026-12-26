/* What the five headless emulators share: arguments, the button script, checkpoints, and writing files. Valid C and C++. */
#ifndef HEADLESS_COMMON_H
#define HEADLESS_COMMON_H

#include <direct.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wchar.h>

#define PATH_SIZE 1024
#ifndef SOUND_RATE
#define SOUND_RATE 32768
#endif
#ifndef POINTER
#define POINTER "TOUCH:" /* the one name in the button script that has a place: NAME:x,y */
#endif
#define NO_TOUCH -1
/* A console with a touch screen and a stick also defines STICK_EDGE: then STICK:x,y works too, from -STICK_EDGE to STICK_EDGE, with right and up positive.
 * A console with two sticks defines POINTER for the left one and POINTER2, such as "RSTICK:", for the right one. Both have the same places. */
/* A console that defines MEMORY has --follow and --always. It must have the two functions declared here: they copy from and to the memory as the game's main
 * processor sees it, without disturbing the game, and say false when there is no such memory. */
#ifdef POINTER2
#define STICK_REST NO_TOUCH
#else
#define STICK_REST 0
#endif

enum { DONE = 0, BAD_INPUT = 1, CRASHED = 3 };

static const char* program;   /* set by main */
static const wchar_t* out;    /* the folder for the results */

static void fail(const char* what, const wchar_t* which) {
	fprintf(stderr, "%s: %s%s%ls\n", program, what, which ? ": " : "", which ? which : L"");
	exit(BAD_INPUT);
}

static void* memory(void* old, size_t size) {
	void* p = realloc(old, size);
	if (!p) {
		fail("out of memory", NULL);
	}
	return p;
}

/* ---- Files ---- */

static FILE* openFile(const wchar_t* path, const wchar_t* mode) {
	FILE* f = _wfopen(path, mode);
	if (!f) {
		fail("cannot open", path);
	}
	return f;
}

static void makeOut(void) {
	if (_wmkdir(out) && errno != EEXIST) {
		fail("cannot make this folder", out);
	}
}

static FILE* create(const wchar_t* name) {
	wchar_t path[PATH_SIZE];
	if (swprintf(path, PATH_SIZE, L"%ls/%ls", out, name) < 0) {
		fail("this path is too long", out);
	}
	return openFile(path, L"wb");
}

static void put(FILE* f, const void* data, size_t size) {
	if (fwrite(data, 1, size, f) != size) {
		fail("cannot write, is the disk full?", NULL);
	}
}

static void finish(FILE* f) {
	if (ferror(f) || fclose(f)) {
		fail("cannot write, is the disk full?", NULL);
	}
}

/* Writes DATA as 000600.NAME for frame 600. */
static void putAt(uint32_t frame, const wchar_t* name, const void* data, size_t size) {
	wchar_t full[64];
	swprintf(full, 64, L"%06u.%ls", frame, name);
	FILE* f = create(full);
	put(f, data, size);
	finish(f);
}

static uint8_t* readFile(const wchar_t* path, size_t limit, size_t* size) {
	FILE* f = openFile(path, L"rb");
	_fseeki64(f, 0, SEEK_END);
	int64_t length = _ftelli64(f);
	rewind(f);
	if (length <= 0 || (uint64_t) length > limit) {
		fail(length > 0 ? "this file is too big" : "this file is empty", path);
	}
	uint8_t* data = (uint8_t*) memory(NULL, (size_t) length);
	if (fread(data, 1, (size_t) length, f) != (size_t) length) {
		fail("cannot read", path);
	}
	fclose(f);
	*size = (size_t) length;
	return data;
}

/* ---- Picture ---- */

static uint64_t fnv1a(const void* data, size_t size) {
	const uint8_t* p = (const uint8_t*) data;
	uint64_t hash = 0xCBF29CE484222325ull;
	for (size_t i = 0; i < size; ++i) {
		hash = (hash ^ p[i]) * 0x100000001B3ull;
	}
	return hash;
}

static uint32_t crc(uint32_t c, const uint8_t* data, size_t size) {
	static uint32_t table[256];
	for (uint32_t i = 0; !table[255] && i < 256; ++i) {
		uint32_t v = i;
		for (int bit = 0; bit < 8; ++bit) {
			v = v & 1 ? 0xEDB88320 ^ (v >> 1) : v >> 1;
		}
		table[i] = v;
	}
	for (size_t i = 0; i < size; ++i) {
		c = table[(c ^ data[i]) & 0xFF] ^ (c >> 8);
	}
	return c;
}

static void big32(uint8_t* to, uint32_t v) {
	to[0] = (uint8_t) (v >> 24); to[1] = (uint8_t) (v >> 16); to[2] = (uint8_t) (v >> 8); to[3] = (uint8_t) v;
}

static void chunk(FILE* f, const char* name, const uint8_t* data, uint32_t size) {
	uint8_t head[8], tail[4];
	big32(head, size);
	memcpy(head + 4, name, 4);
	put(f, head, 8);
	put(f, data, size);
	big32(tail, ~crc(crc(0xFFFFFFFF, head + 4, 4), data, size));
	put(f, tail, 4);
}

/* A PNG without compression: one deflate block for each line. RGB has three bytes for each pixel. */
static void writePng(uint32_t frame, const uint8_t* rgb, uint32_t width, uint32_t height) {
	uint32_t line = 1 + width * 3, size = 2 + height * (5 + line) + 4, a = 1, b = 0;
	uint8_t* data = (uint8_t*) memory(NULL, size);
	uint8_t* to = data;
	*to++ = 0x78; *to++ = 0x01;
	for (uint32_t y = 0; y < height; ++y) {
		*to++ = y == height - 1;
		*to++ = line & 0xFF; *to++ = (uint8_t) (line >> 8); *to++ = ~line & 0xFF; *to++ = (uint8_t) (~line >> 8);
		to[0] = 0; /* no filter */
		memcpy(to + 1, rgb + y * width * 3, width * 3);
		for (uint32_t i = 0; i < line; ++i) {
			a = (a + *to++) % 65521;
			b = (b + a) % 65521;
		}
	}
	big32(to, b << 16 | a);
	uint8_t head[13] = { 0 };
	big32(head, width);
	big32(head + 4, height);
	head[8] = 8; head[9] = 2;
	wchar_t name[32];
	swprintf(name, 32, L"%06u.png", frame);
	FILE* f = create(name);
	put(f, "\x89PNG\r\n\x1a\n", 8);
	chunk(f, "IHDR", head, sizeof(head));
	chunk(f, "IDAT", data, size);
	chunk(f, "IEND", head, 0);
	finish(f);
	free(data);
}

/* ---- Sound ---- */

static FILE* startWav(void) {
	uint8_t empty[44] = { 0 };
	FILE* f = create(L"sound.wav");
	put(f, empty, 44); /* finishWav fills it in */
	return f;
}

static void finishWav(FILE* f, uint32_t bytes) {
	struct {
		char riff[4]; uint32_t size; char wavefmt[8]; uint32_t fmtSize; uint16_t format, channels;
		uint32_t rate, byteRate; uint16_t block, bits; char data[4]; uint32_t dataSize;
	} h = { { 'R','I','F','F' }, 36 + bytes, { 'W','A','V','E','f','m','t',' ' }, 16, 1, 2, SOUND_RATE, SOUND_RATE * 4, 4, 16, { 'd','a','t','a' }, bytes };
	rewind(f);
	put(f, &h, 44);
	finish(f);
}

/* ---- The button script ---- */

struct Press { uint32_t frame, keys; int x, y, stickX, stickY; };
struct Script { struct Press* list; size_t count, next; struct Press now; };

/* NAMES has the console's own button bits in order. WIDTH and HEIGHT are how many places the touch screen or stick has, or 0. */
static bool parseKeys(char* text, const char* const* names, int count, int width, int height, struct Press* p) {
	p->keys = 0;
	p->x = p->y = NO_TOUCH;
	p->stickX = p->stickY = STICK_REST;
	if (!strcmp(text, "-")) {
		return true;
	}
	size_t length = strlen(text);
	if (!length || text[0] == '+' || text[length - 1] == '+') {
		return false;
	}
	for (char* name = strtok(text, "+"); name; name = strtok(NULL, "+")) {
		if (width && !_strnicmp(name, POINTER, strlen(POINTER))) {
			char rest;
			if (sscanf(name + strlen(POINTER), "%d,%d%c", &p->x, &p->y, &rest) != 2 || p->x < 0 || p->x >= width || p->y < 0 || p->y >= height) {
				return false;
			}
			continue;
		}
#ifdef POINTER2
		if (!_strnicmp(name, POINTER2, strlen(POINTER2))) {
			char rest;
			if (sscanf(name + strlen(POINTER2), "%d,%d%c", &p->stickX, &p->stickY, &rest) != 2 || p->stickX < 0 || p->stickX >= width || p->stickY < 0 || p->stickY >= height) {
				return false;
			}
			continue;
		}
#endif
#ifdef STICK_EDGE
		if (!_strnicmp(name, "STICK:", 6)) {
			char rest;
			if (sscanf(name + 6, "%d,%d%c", &p->stickX, &p->stickY, &rest) != 2 || abs(p->stickX) > STICK_EDGE || abs(p->stickY) > STICK_EDGE) {
				return false;
			}
			continue;
		}
#endif
		int i = 0;
		while (i < count && _stricmp(name, names[i])) {
			++i;
		}
		if (i == count) {
			return false;
		}
		p->keys |= 1u << i;
	}
	return true;
}

static struct Script readScript(const wchar_t* path, const char* const* names, int count, int width, int height) {
	struct Script s;
	memset(&s, 0, sizeof(s));
	s.now.x = s.now.y = NO_TOUCH;
	s.now.stickX = s.now.stickY = STICK_REST;
	if (!path) {
		return s;
	}
	FILE* f = openFile(path, L"r");
	char line[256], keys[128], extra[2];
	for (int n = 1; fgets(line, sizeof(line), f); ++n) {
		char* text = n == 1 && !strncmp(line, "\xEF\xBB\xBF", 3) ? line + 3 : line;
		bool whole = strchr(line, '\n') || feof(f);
		text[strcspn(text, "#\r\n")] = 0;
		if (whole && !text[strspn(text, " \t")]) {
			continue;
		}
		struct Press p;
		long long at;
		if (!whole || sscanf(text, "%lld %127s %1s", &at, keys, extra) != 2 || at < 1 || at > UINT32_MAX || !parseKeys(keys, names, count, width, height, &p)
		    || (s.count && at <= s.list[s.count - 1].frame)) {
			fprintf(stderr, "%s: line %d of the button script is wrong. Write FRAME BUTTONS, with frames from 1 and going up\n", program, n);
			exit(BAD_INPUT);
		}
		p.frame = (uint32_t) at;
		s.list = (struct Press*) memory(s.list, (s.count + 1) * sizeof(p));
		s.list[s.count++] = p;
	}
	fclose(f);
	return s;
}

/* What is held in this frame. Call it for every frame, in order. */
static struct Press pressAt(struct Script* s, uint32_t frame) {
	if (s->next < s->count && s->list[s->next].frame == frame) {
		s->now = s->list[s->next++];
	}
	return s->now;
}

/* ---- Memory that is followed, and values that stay ---- */

#ifdef MEMORY
#define MEMORY_USAGE \
	"  --follow NAME=AT:SIZE  write to memory.tsv how this memory changes, frame by frame. All in hexadecimal. AT can be POINTER+OFFSET\n" \
	"  --always AT:MASK=VALUE  before every frame, set these bits of a byte\n"

static bool readMemory(uint32_t at, void* to, uint32_t size);
static bool writeMemory(uint32_t at, const void* from, uint32_t size);

struct Place { uint32_t at, offset; bool pointer; };
static struct Always { struct Place place; uint8_t mask, value; } always[32];
static struct Follow { char name[64]; struct Place place; uint32_t size; uint8_t *was, *now; bool there; } follow[64];
static size_t alwaysCount, followCount;
static FILE* followFile;

/* AT or POINTER+OFFSET, up to the colon. */
static bool readPlace(const wchar_t* text, struct Place* p, const wchar_t** rest) {
	wchar_t* end;
	p->at = wcstoul(text, &end, 16);
	p->offset = 0;
	p->pointer = end != text && *end == L'+';
	if (p->pointer) {
		text = end + 1;
		p->offset = wcstoul(text, &end, 16);
	}
	*rest = end + 1;
	return end != text && *end == L':';
}

static bool findPlace(const struct Place* p, uint32_t* at) {
	uint8_t b[4];
	*at = p->at;
	if (!p->pointer) {
		return true;
	}
	if (!readMemory(p->at, b, 4)) {
		return false;
	}
	*at = b[0] | b[1] << 8 | b[2] << 16 | (uint32_t) b[3] << 24;
	if (!*at) {
		return false; /* the game has not set it yet */
	}
	*at += p->offset;
	return true;
}

static void readAlways(const wchar_t* text) {
	struct Always a;
	const wchar_t* rest;
	wchar_t* end;
	bool good = readPlace(text, &a.place, &rest);
	unsigned long mask = good ? wcstoul(rest, &end, 16) : 0, value = 0;
	good = good && *end == L'=';
	if (good) {
		rest = end + 1;
		value = wcstoul(rest, &end, 16);
		good = end != rest && !*end;
	}
	if (!good || !mask || mask > 0xFF || (value & ~mask) || alwaysCount == sizeof(always) / sizeof(always[0])) {
		fail("--always needs AT:MASK=VALUE or POINTER+OFFSET:MASK=VALUE, up to 32 times", text);
	}
	a.mask = (uint8_t) mask;
	a.value = (uint8_t) value;
	always[alwaysCount++] = a;
}

static void readFollow(const wchar_t* text) {
	const wchar_t *equal = wcschr(text, L'='), *rest;
	wchar_t* end;
	struct Follow f;
	memset(&f, 0, sizeof(f));
	bool good = equal && equal > text && equal - text < 64 && followCount < sizeof(follow) / sizeof(follow[0]);
	for (int i = 0; good && i < equal - text; ++i) {
		good = text[i] > 32 && text[i] < 127;
		f.name[i] = (char) text[i];
	}
	good = good && readPlace(equal + 1, &f.place, &rest);
	f.size = good ? wcstoul(rest, &end, 16) : 0;
	if (!good || *end || !f.size || f.size > 0x1000000) {
		fail("--follow needs NAME=AT:SIZE or NAME=POINTER+OFFSET:SIZE, up to 64 times", text);
	}
	f.was = (uint8_t*) memory(NULL, f.size);
	f.now = (uint8_t*) memory(NULL, f.size);
	follow[followCount++] = f;
}

/* Call it before every frame. */
static void setAlways(void) {
	for (size_t i = 0; i < alwaysCount; ++i) {
		uint32_t at;
		uint8_t v;
		if (findPlace(&always[i].place, &at) && readMemory(at, &v, 1)) {
			v = (uint8_t) ((v & ~always[i].mask) | always[i].value);
			writeMemory(at, &v, 1);
		}
	}
}

/* Call it after every frame. Only what has changed is written: frame, name, offset, bytes. An offset of "-" means that the memory is not there. */
static void followMemory(uint32_t frame) {
	if (followCount && !followFile) {
		followFile = create(L"memory.tsv");
		fputs("frame\tname\toffset\tbytes\n", followFile);
	}
	for (size_t i = 0; i < followCount; ++i) {
		struct Follow* f = &follow[i];
		uint32_t at;
		bool there = findPlace(&f->place, &at) && readMemory(at, f->now, f->size);
		if (!there && f->there) {
			fprintf(followFile, "%u\t%s\t-\t\n", frame, f->name);
		}
		for (uint32_t a = 0; there && a < f->size;) {
			uint32_t b = a;
			if (!f->there) {
				b = f->size; /* all of it */
			} else {
				while (b < f->size && f->now[b] != f->was[b]) {
					++b;
				}
			}
			if (b > a) {
				fprintf(followFile, "%u\t%s\t%x\t", frame, f->name, a);
				for (uint32_t k = a; k < b; ++k) {
					fprintf(followFile, "%02x", f->now[k]);
				}
				fputc('\n', followFile);
			}
			a = b + 1;
		}
		f->there = there;
		if (there) {
			memcpy(f->was, f->now, f->size);
		}
	}
}

static void finishFollow(void) {
	if (followFile) {
		finish(followFile);
		followFile = NULL;
	}
}
#endif

/* ---- The options that all have ---- */

struct Options {
	const wchar_t *rom, *save, *bios, *input;
	uint32_t frames, every;
	int64_t clock;
	bool ram, sound;
	uint8_t* wanted; /* one for each frame */
};

static int64_t number(const wchar_t* text, const char* what, int64_t low, int64_t high) {
	wchar_t* end;
	errno = 0;
	int64_t v = _wcstoi64(text, &end, 10);
	if (end == text || *end || errno || v < low || v > high) {
		fail(what, text);
	}
	return v;
}

static struct Options readOptions(int argc, wchar_t** argv, const char* usage) {
	struct Options o;
	const wchar_t* at = NULL;
	memset(&o, 0, sizeof(o));
	o.clock = 946684800;
	o.sound = true;
	for (int i = 1; i < argc; ++i) {
		const wchar_t* a = argv[i];
		if (!wcscmp(a, L"--help") || !wcscmp(a, L"-h")) {
			fputs(usage, stdout);
			exit(DONE);
		} else if (!wcscmp(a, L"--ram")) {
			o.ram = true;
		} else if (!wcscmp(a, L"--no-sound")) {
			o.sound = false;
		} else if (wcsncmp(a, L"--", 2)) {
			if (o.rom) {
				fail("more than one ROM", a);
			}
			o.rom = a;
		} else {
			const wchar_t* value = i + 1 < argc ? argv[++i] : NULL;
			if (!value) {
				fail("unknown option, or its value is missing", a);
			}
			if (!wcscmp(a, L"--out")) { out = value; }
			else if (!wcscmp(a, L"--input")) { o.input = value; }
			else if (!wcscmp(a, L"--at")) { at = value; }
			else if (!wcscmp(a, L"--save")) { o.save = value; }
			else if (!wcscmp(a, L"--bios")) { o.bios = value; }
			else if (!wcscmp(a, L"--frames")) { o.frames = (uint32_t) number(value, "--frames is wrong", 1, 100000000); }
			else if (!wcscmp(a, L"--every")) { o.every = (uint32_t) number(value, "--every is wrong", 1, 100000000); }
			else if (!wcscmp(a, L"--clock")) { o.clock = number(value, "--clock is wrong", 946684800, 4102444799); } /* 2000 to 2099 */
#ifdef MEMORY
			else if (!wcscmp(a, L"--follow")) { readFollow(value); }
			else if (!wcscmp(a, L"--always")) { readAlways(value); }
#endif
			else { fail("unknown option", a); }
		}
	}
	if (!o.rom || !out || !o.frames) {
		fputs(usage, stderr);
		exit(BAD_INPUT);
	}
	if (o.sound && (uint64_t) o.frames * (SOUND_RATE / 14) > UINT32_MAX) {
		fail("too many frames for one sound file, add --no-sound", NULL);
	}
	o.wanted = (uint8_t*) memory(NULL, (size_t) o.frames + 1);
	memset(o.wanted, 0, (size_t) o.frames + 1);
	for (const wchar_t* p = at; p;) {
		wchar_t* end;
		unsigned long n = wcstoul(p, &end, 10);
		if (end == p || (*end && *end != L',') || !n || n > o.frames) {
			fail("--at needs frame numbers from 1 to --frames, with commas between them", at);
		}
		o.wanted[n] = 1;
		p = *end ? end + 1 : NULL;
	}
	return o;
}

static bool isCheckpoint(const struct Options* o, uint32_t frame) {
	return o->wanted[frame] || (o->every && frame % o->every == 0);
}

#endif
