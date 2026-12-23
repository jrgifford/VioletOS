#pragma once
// The viewer's touch reports as the fixture reads them from UART0: six bytes
// each, a press {9, x, y, low bits, 1, 1} or a release of six zeros
// (tools/emulator/viewer.c send_report). Nothing marks where one starts, so a
// lost byte would put every later report out of step; the parser finds its
// place again. services/touch/test_report.py runs this on the host.
#include <stdbool.h>
#include <stdint.h>

enum { TOUCH_REPORT_BYTES = 6, TOUCH_REPORT_STALE_MS = 200 };

struct touch_report {
    uint8_t current[TOUCH_REPORT_BYTES], pending[TOUCH_REPORT_BYTES];
    unsigned count;
    uint32_t last; // ticks when the last byte came
};

static inline bool touch_report_valid(const uint8_t *b) {
    if (b[0] == 9) return b[4] == 1 && b[5] == 1;
    return !(b[0] | b[1] | b[2] | b[3] | b[4] | b[5]);
}

// Take one byte; true when it completes a report, now in `current`. Six bytes
// that are not a report are out of step: drop the first and keep looking, so a
// lost byte costs its own report and the next one is read whole.
static inline bool touch_report_byte(struct touch_report *r, uint8_t byte, uint32_t now) {
    r->pending[r->count++] = byte;
    r->last = now;
    if (r->count < TOUCH_REPORT_BYTES) return false;
    if (!touch_report_valid(r->pending)) {
        r->count--;
        for (unsigned j = 0; j < r->count; j++) r->pending[j] = r->pending[j + 1];
        return false;
    }
    for (unsigned j = 0; j < TOUCH_REPORT_BYTES; j++) r->current[j] = r->pending[j];
    r->count = 0;
    return true;
}

// Call when a poll finds nothing to read. The host writes a report whole, so
// one still unfinished after `stale` ticks lost a byte and no later report has
// come to show it. Drop it and lift the finger: it may have been the release.
static inline void touch_report_idle(struct touch_report *r, uint32_t now, uint32_t stale) {
    if (!r->count || now - r->last < stale) return;
    r->count = 0;
    for (unsigned j = 0; j < TOUCH_REPORT_BYTES; j++) r->current[j] = 0;
}
