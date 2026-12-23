#!/usr/bin/env python3
"""The QEMU touch fixture's report parser (targets/qemu/touch_report.h) on the host."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
HARNESS = r'''
#include <assert.h>
#include <string.h>
#include "touch_report.h"
enum { STALE = 200 };
static const uint8_t down[6] = {9, 22, 50, 0x85, 1, 1}, moved[6] = {9, 23, 51, 0x12, 1, 1}, up[6];
static bool is(const struct touch_report *r, const uint8_t *want) { return !memcmp(r->current, want, 6); }
/* Send a report without byte `lost` (6 loses nothing). */
static void send(struct touch_report *r, const uint8_t *report, unsigned lost, uint32_t now) {
    for (unsigned i = 0; i < 6; i++) if (i != lost) touch_report_byte(r, report[i], now);
}
int main(void) {
    /* Whole reports arrive as sent, and a held finger stays down. */
    struct touch_report r = {0};
    for (unsigned i = 0; i < 5; i++) assert(!touch_report_byte(&r, down[i], 0));
    assert(is(&r, up));
    assert(touch_report_byte(&r, down[5], 0) && is(&r, down));
    touch_report_idle(&r, 100000, STALE);
    assert(is(&r, down));

    /* A report split across polls is kept until it is stale. */
    for (unsigned i = 0; i < 6; i++) {
        touch_report_idle(&r, 1000 + i * (STALE - 1), STALE);
        touch_report_byte(&r, moved[i], 1000 + i * (STALE - 1));
    }
    assert(is(&r, moved));

    /* Whichever byte of a press is lost, nothing is misread: the finger stays
       as it was until the next report, which is read whole. */
    for (unsigned y = 0; y < 1600; y++)
        for (unsigned lost = 0; lost < 6; lost++) {
            unsigned x = y * 7 % 720;
            const uint8_t press[6] = {9, x >> 4, y >> 4, (x & 15) << 4 | (y & 15), 1, 1};
            struct touch_report s = {0};
            for (unsigned i = 0; i < 6; i++) if (i != lost) assert(!touch_report_byte(&s, press[i], 0));
            for (unsigned i = 0; i < 6; i++) {
                assert(is(&s, up));
                assert(touch_report_byte(&s, moved[i], 0) == (i == 5));
            }
            assert(is(&s, moved));
            send(&s, up, 6, 0);
            assert(is(&s, up) && s.count == 0);
            /* The same when a release follows. */
            send(&s, press, lost, 0);
            send(&s, up, 6, 0);
            assert(is(&s, up));
        }

    /* A release that lost a byte, with nothing after it: the first pause lifts
       the finger, and the next press is read whole. The clock wraps. */
    for (unsigned lost = 0; lost < 6; lost++) {
        struct touch_report s = {0};
        uint32_t now = UINT32_MAX - 50;
        send(&s, down, 6, now);
        send(&s, up, lost, now);
        touch_report_idle(&s, now + STALE - 1, STALE);
        assert(s.count == 5 && is(&s, down));
        touch_report_idle(&s, now + STALE, STALE);
        assert(s.count == 0 && is(&s, up));
        send(&s, moved, 6, now + STALE);
        assert(is(&s, moved));
    }
}
'''


class Report(unittest.TestCase):
    def test_reports_and_recovery_from_a_lost_byte(self):
        cc = os.environ.get("CC") or shutil.which("cc") or "cc"
        with tempfile.TemporaryDirectory() as tmp:
            source, binary = Path(tmp) / "report.c", Path(tmp) / "report"
            source.write_text(HARNESS)
            subprocess.run([cc, "-std=gnu11", "-Wall", "-Wextra", "-Werror", "-UNDEBUG", "-I", REPO / "targets/qemu",
                            source, "-o", binary], check=True)
            subprocess.run([binary], check=True)


if __name__ == "__main__":
    unittest.main()
