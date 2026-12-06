/*
 * Test-only uinput keyboard injector for host/VM nested-presenter checks.
 *
 * Build:  cc -O2 scripts/uinput-type.c -o /tmp/uinput-type
 * Use:    /tmp/uinput-type 'echo HELLO > /tmp/out.txt' --enter
 *
 * The process needs write access to /dev/uinput (root or an ACL/group grant).
 * It creates a temporary virtual keyboard, emits evdev key codes for the given
 * ASCII text (plus optional Enter), then destroys the device. Do not use it
 * for automated input in a real session; it exists to exercise
 * KWin/libinput -> Tridim -> client routing on a disposable nested window.
 */
#include <linux/uinput.h>
#include <linux/input-event-codes.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/ioctl.h>

static int fd;

static void emit(int type, int code, int value) {
    struct input_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = type; ev.code = code; ev.value = value;
    if (write(fd, &ev, sizeof(ev)) != sizeof(ev)) { perror("write uinput"); exit(1); }
}
static void syn(void) { emit(EV_SYN, SYN_REPORT, 0); usleep(12000); }
static void key(int code, int down) { emit(EV_KEY, code, down); syn(); }

struct mapped { int code; int shift; };
static struct mapped map_char(char c) {
    static const struct { char c; int code; } letters[] = {
        {'a', KEY_A}, {'b', KEY_B}, {'c', KEY_C}, {'d', KEY_D}, {'e', KEY_E},
        {'f', KEY_F}, {'g', KEY_G}, {'h', KEY_H}, {'i', KEY_I}, {'j', KEY_J},
        {'k', KEY_K}, {'l', KEY_L}, {'m', KEY_M}, {'n', KEY_N}, {'o', KEY_O},
        {'p', KEY_P}, {'q', KEY_Q}, {'r', KEY_R}, {'s', KEY_S}, {'t', KEY_T},
        {'u', KEY_U}, {'v', KEY_V}, {'w', KEY_W}, {'x', KEY_X}, {'y', KEY_Y},
        {'z', KEY_Z},
    };
    char lower = (c >= 'A' && c <= 'Z') ? (char)(c - 'A' + 'a') : c;
    for (size_t i = 0; i < sizeof(letters) / sizeof(letters[0]); i++) {
        if (letters[i].c == lower) {
            return (struct mapped){letters[i].code, c >= 'A' && c <= 'Z'};
        }
    }
    switch (c) {
        case '1': return (struct mapped){KEY_1, 0}; case '2': return (struct mapped){KEY_2, 0};
        case '3': return (struct mapped){KEY_3, 0}; case '4': return (struct mapped){KEY_4, 0};
        case '5': return (struct mapped){KEY_5, 0}; case '6': return (struct mapped){KEY_6, 0};
        case '7': return (struct mapped){KEY_7, 0}; case '8': return (struct mapped){KEY_8, 0};
        case '9': return (struct mapped){KEY_9, 0}; case '0': return (struct mapped){KEY_0, 0};
        case ' ': return (struct mapped){KEY_SPACE, 0};
        case '\n': return (struct mapped){KEY_ENTER, 0};
        case '\t': return (struct mapped){KEY_TAB, 0};
        case '-': return (struct mapped){KEY_MINUS, 0};
        case '_': return (struct mapped){KEY_MINUS, 1};
        case '=': return (struct mapped){KEY_EQUAL, 0};
        case '+': return (struct mapped){KEY_EQUAL, 1};
        case '/': return (struct mapped){KEY_SLASH, 0};
        case '.': return (struct mapped){KEY_DOT, 0};
        case ',': return (struct mapped){KEY_COMMA, 0};
        case ';': return (struct mapped){KEY_SEMICOLON, 0};
        case ':': return (struct mapped){KEY_SEMICOLON, 1};
        case '\'': return (struct mapped){KEY_APOSTROPHE, 0};
        case '"': return (struct mapped){KEY_APOSTROPHE, 1};
        case '>': return (struct mapped){KEY_DOT, 1};
        case '<': return (struct mapped){KEY_COMMA, 1};
        case '!': return (struct mapped){KEY_1, 1};
        case '@': return (struct mapped){KEY_2, 1};
        case '#': return (struct mapped){KEY_3, 1};
        case '$': return (struct mapped){KEY_4, 1};
        case '%': return (struct mapped){KEY_5, 1};
        case '^': return (struct mapped){KEY_6, 1};
        case '&': return (struct mapped){KEY_7, 1};
        case '*': return (struct mapped){KEY_8, 1};
        case '(': return (struct mapped){KEY_9, 1};
        case ')': return (struct mapped){KEY_0, 1};
        default: return (struct mapped){0, 0};
    }
}

int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: %s TEXT [--enter]\n", argv[0]); return 2; }
    fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK);
    if (fd < 0) { perror("/dev/uinput"); return 1; }
    if (ioctl(fd, UI_SET_EVBIT, EV_KEY) < 0 || ioctl(fd, UI_SET_EVBIT, EV_SYN) < 0) { perror("evbit"); return 1; }
    for (int k = 0; k <= KEY_MAX; k++) ioctl(fd, UI_SET_KEYBIT, k);
    struct uinput_setup setup;
    memset(&setup, 0, sizeof(setup));
    setup.id.bustype = BUS_USB;
    setup.id.vendor = 0x1209;
    setup.id.product = 0x0001;
    snprintf(setup.name, sizeof(setup.name), "tridim-test-keyboard");
    if (ioctl(fd, UI_DEV_SETUP, &setup) < 0 || ioctl(fd, UI_DEV_CREATE) < 0) { perror("create"); return 1; }
    usleep(600000);
    for (const char *p = argv[1]; *p; p++) {
        struct mapped m = map_char(*p);
        if (!m.code) { fprintf(stderr, "unmapped char %c\n", *p); continue; }
        if (m.shift) key(KEY_LEFTSHIFT, 1);
        key(m.code, 1);
        key(m.code, 0);
        if (m.shift) key(KEY_LEFTSHIFT, 0);
    }
    if (argc > 2 && strcmp(argv[2], "--enter") == 0) key(KEY_ENTER, 1), key(KEY_ENTER, 0);
    usleep(200000);
    ioctl(fd, UI_DEV_DESTROY);
    close(fd);
    return 0;
}
