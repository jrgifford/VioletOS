#include "ssc_wire.h"

struct rd {
    const uint8_t *p;
    size_t n, i;
};
enum { WT_VARINT = 0, WT_I64 = 1, WT_LEN = 2, WT_I32 = 5 };

static void zero(void *p, size_t n)
{
    volatile uint8_t *q = p;
    while (n--) *q++ = 0;
}

static int rd_varint(struct rd *r, uint64_t *v)
{
    uint64_t x = 0;
    for (unsigned k = 0; k < 10; k++) {
        if (r->i >= r->n) return SSC_E_MALFORMED;
        uint8_t b = r->p[r->i++];
        if (k == 9 && b > 1) return SSC_E_MALFORMED;
        x |= (uint64_t)(b & 0x7f) << (7 * k);
        if (!(b & 0x80)) {
            *v = x;
            return SSC_OK;
        }
    }
    return SSC_E_MALFORMED;
}

static int rd_fixed(struct rd *r, unsigned bytes, uint64_t *v)
{
    if (r->n - r->i < bytes) return SSC_E_MALFORMED;
    uint64_t x = 0;
    for (unsigned k = 0; k < bytes; k++) x |= (uint64_t)r->p[r->i + k] << (8 * k);
    r->i += bytes;
    *v = x;
    return SSC_OK;
}

static int rd_tag(struct rd *r, uint32_t *field, unsigned *wt)
{
    uint64_t k;
    if (rd_varint(r, &k)) return SSC_E_MALFORMED;
    if (k > 0xffffffffu || (k >> 3) == 0 || (k >> 3) > 0x1fffffffu) return SSC_E_MALFORMED;
    *field = (uint32_t)(k >> 3);
    *wt = (unsigned)(k & 7);
    return (*wt == WT_VARINT || *wt == WT_I64 || *wt == WT_LEN || *wt == WT_I32)
           ? SSC_OK : SSC_E_MALFORMED;
}

static int rd_len(struct rd *r, struct rd *sub)
{
    uint64_t l;
    if (rd_varint(r, &l) || l > r->n - r->i) return SSC_E_MALFORMED;
    sub->p = r->p + r->i;
    sub->n = (size_t)l;
    sub->i = 0;
    r->i += (size_t)l;
    return SSC_OK;
}

static int rd_skip(struct rd *r, unsigned wt)
{
    uint64_t v;
    struct rd s;
    switch (wt) {
    case WT_VARINT: return rd_varint(r, &v);
    case WT_I64: return rd_fixed(r, 8, &v);
    case WT_I32: return rd_fixed(r, 4, &v);
    case WT_LEN: return rd_len(r, &s);
    default: return SSC_E_MALFORMED;
    }
}

#define WANT(wt_, want_) do { if ((wt_) != (want_)) return SSC_E_MALFORMED; } while (0)
#define ONCE(mask_, bit_) do { if ((mask_) & (bit_)) return SSC_E_MALFORMED; (mask_) |= (bit_); } while (0)

struct ev {
    uint32_t msg_id;
    uint64_t ts;
    struct rd payload;
};

static int suid_eq(const struct ssc_suid *a, uint64_t lo, uint64_t hi)
{
    return a->low == lo && a->high == hi;
}

static int dec_suid(struct rd *r, struct ssc_suid *s)
{
    unsigned seen = 0;
    uint32_t f;
    unsigned wt;
    uint64_t v;
    while (r->i < r->n) {
        if (rd_tag(r, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1 || f == 2) {
            WANT(wt, WT_I64);
            ONCE(seen, f);
            if (rd_fixed(r, 8, &v)) return SSC_E_MALFORMED;
            if (f == 1) s->low = v;
            else s->high = v;
        } else if (rd_skip(r, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    return seen == 3 ? SSC_OK : SSC_E_MALFORMED;
}

static int dec_event(struct rd *r, struct ev *e)
{
    unsigned seen = 0;
    uint32_t f;
    unsigned wt;
    uint64_t v;
    while (r->i < r->n) {
        if (rd_tag(r, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1) {
            WANT(wt, WT_I32);
            ONCE(seen, 1);
            if (rd_fixed(r, 4, &v)) return SSC_E_MALFORMED;
            e->msg_id = (uint32_t)v;
        } else if (f == 2) {
            WANT(wt, WT_I64);
            ONCE(seen, 2);
            if (rd_fixed(r, 8, &e->ts)) return SSC_E_MALFORMED;
        } else if (f == 3) {
            WANT(wt, WT_LEN);
            ONCE(seen, 4);
            if (rd_len(r, &e->payload)) return SSC_E_MALFORMED;
        } else if (rd_skip(r, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    return seen == 7 ? SSC_OK : SSC_E_MALFORMED;
}

static int is_control_msgid(uint32_t id)
{
    return id == 128 || id == 129 || id == 130 || id == 131 ||
           id == 133 || id == 768 || id == 769;
}

struct wr {
    uint8_t *p;
    size_t cap, n;
    int bad;
};
static void w8(struct wr *w, uint8_t b)
{
    if (w->n < w->cap) w->p[w->n] = b;
    else w->bad = 1;
    w->n++;
}
static void wvar(struct wr *w, uint64_t v)
{
    while (v >= 0x80) {
        w8(w, (uint8_t)(v | 0x80));
        v >>= 7;
    }
    w8(w, (uint8_t)v);
}
static unsigned varint_len(uint64_t v)
{
    unsigned n = 1;
    while (v >= 0x80) {
        ++n;
        v >>= 7;
    }
    return n;
}
static void wfix(struct wr *w, uint64_t v, unsigned bytes)
{
    for (unsigned k = 0; k < bytes; k++) w8(w, (uint8_t)(v >> (8 * k)));
}
static void wbytes(struct wr *w, const void *b, size_t n)
{
    const uint8_t *q = b;
    for (size_t k = 0; k < n; k++) w8(w, q[k]);
}

static int enc_client_req(uint8_t *out, size_t cap, size_t *len,
                          uint64_t suid_low, uint64_t suid_high,
                          uint32_t msg_id, const uint8_t *inner, size_t inner_len)
{
    if (!out || !len || !inner) return SSC_E_ARG;
    size_t std_req = 1 + varint_len(inner_len) + inner_len;
    struct wr w = {out, cap, 0, 0};
    w8(&w, 0x0a); w8(&w, 18);                 /* field 1: suid */
    w8(&w, 0x09); wfix(&w, suid_low, 8);
    w8(&w, 0x11); wfix(&w, suid_high, 8);
    w8(&w, 0x15); wfix(&w, msg_id, 4);        /* field 2: msg_id */
    w8(&w, 0x1a); w8(&w, 4);                  /* field 3: susp_config */
    w8(&w, 0x08); w8(&w, 1);                  /*   client_proc_type = APSS */
    w8(&w, 0x10); w8(&w, 0);                  /*   delivery_type = WAKEUP */
    w8(&w, 0x22); wvar(&w, std_req);          /* field 4: request (sns_std_request) */
    w8(&w, 0x12); wvar(&w, inner_len); wbytes(&w, inner, inner_len);
    w8(&w, 0x38); w8(&w, 1);                  /* field 7: client_tech = SENSORS */
    if (w.bad) {
        zero(out, cap);
        return SSC_E_SPACE;
    }
    *len = w.n;
    return SSC_OK;
}

int ssc_encode_suid_lookup_req(uint8_t *out, size_t cap, size_t *len,
                               const char *dt, size_t dtl, int default_only)
{
    uint8_t inner[80];
    if (!dt || dtl == 0 || dtl > 64) return SSC_E_ARG;
    for (size_t k = 0; k < dtl; k++) {
        if (dt[k] < 0x21 || dt[k] > 0x7e) return SSC_E_ARG;
    }
    struct wr w = {inner, sizeof(inner), 0, 0};
    w8(&w, 0x0a); wvar(&w, dtl); wbytes(&w, dt, dtl);
    w8(&w, 0x10); w8(&w, 1);
    w8(&w, 0x18); w8(&w, default_only ? 1 : 0);
    if (w.bad) return SSC_E_SPACE;
    return enc_client_req(out, cap, len, SSC_LOOKUP_SUID_LOW, SSC_LOOKUP_SUID_HIGH,
                          SSC_MSGID_SUID_REQ, inner, w.n);
}

int ssc_encode_accel_stream_req(uint8_t *out, size_t cap, size_t *len,
                                const struct ssc_suid *suid, uint32_t sample_rate_f32_bits)
{
    if (!suid || (suid->low == 0 && suid->high == 0)) return SSC_E_ARG;
    uint8_t cfg[5] = {
        0x0d,
        (uint8_t)(sample_rate_f32_bits),
        (uint8_t)(sample_rate_f32_bits >> 8),
        (uint8_t)(sample_rate_f32_bits >> 16),
        (uint8_t)(sample_rate_f32_bits >> 24),
    };
    return enc_client_req(out, cap, len, suid->low, suid->high,
                          SSC_MSGID_STD_SENSOR_CONFIG, cfg, sizeof(cfg));
}

static int parse_suid_payload(struct rd payload, const char *dt, size_t dtl, struct ssc_suid *out)
{
    struct rd s;
    uint32_t f;
    unsigned wt, seen = 0, nsuid = 0;
    int dt_ok = 0;
    struct ssc_suid found = {0, 0};
    while (payload.i < payload.n) {
        if (rd_tag(&payload, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1) {
            WANT(wt, WT_LEN);
            ONCE(seen, 1);
            if (rd_len(&payload, &s)) return SSC_E_MALFORMED;
            dt_ok = s.n == dtl;
            for (size_t k = 0; dt_ok && k < dtl; k++) dt_ok = s.p[k] == (uint8_t)dt[k];
        } else if (f == 2) {
            struct ssc_suid t;
            WANT(wt, WT_LEN);
            if (rd_len(&payload, &s) || dec_suid(&s, &t)) return SSC_E_MALFORMED;
            if (nsuid++ == 0) found = t;
        } else if (rd_skip(&payload, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    if (!seen) return SSC_E_MALFORMED;
    if (!dt_ok) return SSC_E_DATATYPE;
    if (nsuid == 0) return SSC_E_ABSENT;
    if ((found.low == 0 && found.high == 0) ||
        suid_eq(&found, SSC_LOOKUP_SUID_LOW, SSC_LOOKUP_SUID_HIGH)) {
        return SSC_E_WRONG_SUID;
    }
    *out = found;
    return SSC_OK;
}

int ssc_decode_suid_event(const uint8_t *p, size_t n, const char *dt, size_t dtl, struct ssc_suid *out)
{
    if (!out) return SSC_E_ARG;
    zero(out, sizeof(*out));
    if (!p || !dt || dtl == 0) return SSC_E_ARG;
    if (n > SSC_REPORT_MAX) return SSC_E_TOOBIG;

    struct rd r = {p, n, 0}, s;
    struct ssc_suid env = {0, 0};
    uint32_t f;
    unsigned wt, seen_suid = 0, ev_cnt = 0;
    int suid_rc = SSC_E_COUNT;

    while (r.i < r.n) {
        if (rd_tag(&r, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1) {
            WANT(wt, WT_LEN);
            ONCE(seen_suid, 1);
            if (rd_len(&r, &s) || dec_suid(&s, &env)) return SSC_E_MALFORMED;
        } else if (f == 2) {
            struct ev e = {0};
            WANT(wt, WT_LEN);
            if (rd_len(&r, &s) || dec_event(&s, &e)) return SSC_E_MALFORMED;
            ++ev_cnt;
            if (e.msg_id == SSC_MSGID_SUID_EVENT) {
                struct ssc_suid tmp = {0, 0};
                int rc = parse_suid_payload(e.payload, dt, dtl, &tmp);
                if (rc == SSC_OK && out->low == 0 && out->high == 0) *out = tmp;
                if (suid_rc != SSC_OK) suid_rc = rc;
            } else if (!is_control_msgid(e.msg_id) && suid_rc != SSC_OK) {
                suid_rc = SSC_E_WRONG_EVENT;
            }
        } else if (rd_skip(&r, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    if (!seen_suid || !ev_cnt) return SSC_E_MALFORMED;
    if (!suid_eq(&env, SSC_LOOKUP_SUID_LOW, SSC_LOOKUP_SUID_HIGH)) return SSC_E_WRONG_SUID;
    if (suid_rc == SSC_OK) return SSC_OK;
    return ev_cnt == 1 && suid_rc == SSC_E_COUNT ? SSC_E_CONTROL : suid_rc;
}

static int dec_attr_name_one(struct rd payload, char *name_out, size_t name_cap)
{
    struct rd attr, val, elem;
    uint32_t f, af, vf, ef;
    unsigned wt, awt, vwt, ewt;
    while (payload.i < payload.n) {
        if (rd_tag(&payload, &f, &wt)) return SSC_E_MALFORMED;
        if (f != 1u) {
            if (rd_skip(&payload, wt)) return SSC_E_MALFORMED;
            continue;
        }
        WANT(wt, WT_LEN);
        if (rd_len(&payload, &attr)) return SSC_E_MALFORMED;
        uint64_t attr_id = UINT64_MAX;
        int have_id = 0, have_val = 0;
        struct rd attr_val = {0};
        while (attr.i < attr.n) {
            if (rd_tag(&attr, &af, &awt)) return SSC_E_MALFORMED;
            if (af == 1u) {
                WANT(awt, WT_VARINT);
                if (rd_varint(&attr, &attr_id)) return SSC_E_MALFORMED;
                have_id = 1;
            } else if (af == 2u) {
                WANT(awt, WT_LEN);
                if (rd_len(&attr, &attr_val)) return SSC_E_MALFORMED;
                have_val = 1;
            } else if (rd_skip(&attr, awt)) {
                return SSC_E_MALFORMED;
            }
        }
        if (!have_id || !have_val || attr_id != 0ull) continue;
        val = attr_val;
        while (val.i < val.n) {
            if (rd_tag(&val, &vf, &vwt)) return SSC_E_MALFORMED;
            if (vf != 1u) {
                if (rd_skip(&val, vwt)) return SSC_E_MALFORMED;
                continue;
            }
            WANT(vwt, WT_LEN);
            if (rd_len(&val, &elem)) return SSC_E_MALFORMED;
            while (elem.i < elem.n) {
                if (rd_tag(&elem, &ef, &ewt)) return SSC_E_MALFORMED;
                if (ef == 2u) {
                    struct rd str;
                    WANT(ewt, WT_LEN);
                    if (rd_len(&elem, &str)) return SSC_E_MALFORMED;
                    size_t out_n = str.n < name_cap - 1u ? str.n : name_cap - 1u;
                    size_t k = 0u;
                    for (; k < out_n; ++k) {
                        uint8_t c = str.p[k];
                        if (c == 0u) break;
                        name_out[k] = (c >= 0x20u && c < 0x7fu) ? (char)c : '?';
                    }
                    name_out[k] = '\0';
                    return k > 0u ? SSC_OK : SSC_E_ABSENT;
                } else if (rd_skip(&elem, ewt)) {
                    return SSC_E_MALFORMED;
                }
            }
        }
    }
    return SSC_E_ABSENT;
}

int ssc_decode_attr_name(const uint8_t *p, size_t n, char *name_out, size_t name_cap)
{
    if (!name_out || name_cap < 2u) return SSC_E_ARG;
    zero(name_out, name_cap);
    if (!p) return SSC_E_ARG;
    if (n > 8192u) return SSC_E_TOOBIG;

    struct rd r = {p, n, 0}, s;
    uint32_t f;
    unsigned wt, seen_suid = 0, ev_cnt = 0;
    struct ssc_suid env = {0, 0};
    while (r.i < r.n) {
        if (rd_tag(&r, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1u) {
            WANT(wt, WT_LEN);
            ONCE(seen_suid, 1u);
            if (rd_len(&r, &s) || dec_suid(&s, &env)) return SSC_E_MALFORMED;
        } else if (f == 2u) {
            struct ev e = {0};
            WANT(wt, WT_LEN);
            if (rd_len(&r, &s) || dec_event(&s, &e)) return SSC_E_MALFORMED;
            ++ev_cnt;
            if (e.msg_id == SSC_MSGID_ATTR_EVENT &&
                dec_attr_name_one(e.payload, name_out, name_cap) == SSC_OK) {
                return SSC_OK;
            }
        } else if (rd_skip(&r, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    if (!seen_suid || !ev_cnt) return SSC_E_MALFORMED;
    return SSC_E_ABSENT;
}

int ssc_f32_to_um(uint32_t bits, int32_t *out)
{
    unsigned neg = bits >> 31, e = (bits >> 23) & 0xff;
    uint64_t m = bits & 0x7fffff, v;
    *out = 0;
    if (e == 0xff) return SSC_E_RANGE;
    int sh;
    if (e == 0) {
        sh = -149;
    } else {
        m |= 0x800000;
        sh = (int)e - 150;
    }
    uint64_t x = m * 1000000ull;
    if (sh >= 0) {
        if (sh > 19) return SSC_E_RANGE;
        v = x << sh;
    } else if (sh <= -63) {
        v = 0;
    } else {
        v = (x + (1ull << (-sh - 1))) >> -sh;
    }
    if (v > (uint64_t)SSC_ACCEL_MAX_UM_S2) return SSC_E_RANGE;
    *out = neg ? -(int32_t)v : (int32_t)v;
    return SSC_OK;
}

int ssc_accel_bind(struct ssc_accel_binding *b, const struct ssc_suid *suid, uint64_t max_age)
{
    if (!b) return SSC_E_ARG;
    zero(b, sizeof(*b));
    if (!suid || max_age == 0 || (suid->low == 0 && suid->high == 0) ||
        suid_eq(suid, SSC_LOOKUP_SUID_LOW, SSC_LOOKUP_SUID_HIGH)) {
        return SSC_E_ARG;
    }
    b->suid = *suid;
    b->max_age = max_age;
    b->bound = 1;
    return SSC_OK;
}

static int decode_accel_one(struct ssc_accel_binding *b, const struct ev *e,
                            uint64_t now, struct ssc_accel_sample *o)
{
    struct rd r = e->payload, s;
    uint32_t f;
    unsigned wt, nax = 0, seen = 0;
    uint32_t ax[3] = {0, 0, 0};
    uint64_t v, status = 0;
    while (r.i < r.n) {
        if (rd_tag(&r, &f, &wt)) return SSC_E_MALFORMED;
        if (f == 1 && wt == WT_I32) {
            if (rd_fixed(&r, 4, &v)) return SSC_E_MALFORMED;
            if (nax < 3) ax[nax] = (uint32_t)v;
            if (++nax > 3) return SSC_E_COUNT;
        } else if (f == 1 && wt == WT_LEN) {
            if (rd_len(&r, &s) || (s.n & 3)) return SSC_E_MALFORMED;
            while (s.i < s.n) {
                if (rd_fixed(&s, 4, &v)) return SSC_E_MALFORMED;
                if (nax < 3) ax[nax] = (uint32_t)v;
                if (++nax > 3) return SSC_E_COUNT;
            }
        } else if (f == 1) {
            return SSC_E_MALFORMED;
        } else if (f == 2) {
            WANT(wt, WT_VARINT);
            ONCE(seen, 1);
            if (rd_varint(&r, &status)) return SSC_E_MALFORMED;
        } else if (rd_skip(&r, wt)) {
            return SSC_E_MALFORMED;
        }
    }
    if (!seen) return SSC_E_MALFORMED;
    if (nax != 3) return SSC_E_COUNT;
    if (status > 3) return SSC_E_STATUS;
    if (e->ts <= b->last_timestamp) return SSC_E_REPLAY;
    if (b->max_age != UINT64_MAX && (e->ts > now || now - e->ts > b->max_age)) return SSC_E_STALE;
    for (unsigned k = 0; k < 3; k++) {
        int rc = ssc_f32_to_um(ax[k], &o->xyz_um_s2[k]);
        if (rc) return rc;
    }
    o->status = (uint32_t)status;
    o->timestamp = e->ts;
    b->last_timestamp = e->ts;
    return SSC_OK;
}

int ssc_decode_accel_events(struct ssc_accel_binding *b, const uint8_t *p, size_t n,
                            uint64_t now, struct ssc_accel_sample *o, unsigned *data_events)
{
    if (data_events) *data_events = 0;
    if (!b || !o) return SSC_E_ARG;
    zero(o, sizeof(*o));
    if (!b->bound || !p) return SSC_E_ARG;
    if (n > SSC_REPORT_MAX) return SSC_E_TOOBIG;

    struct rd r = {p, n, 0}, s;
    struct ssc_suid env = {0, 0};
    uint32_t f;
    unsigned wt, seen_suid = 0, total_ev = 0, got_data = 0;
    int last_err = SSC_E_CONTROL;
    /* An event is not accepted until the entire report and its SUID are valid. */
    struct ssc_accel_binding pending = *b;

    while (r.i < r.n) {
        if (rd_tag(&r, &f, &wt)) {
            zero(o, sizeof(*o));
            if (b->refused < 0xffffffffu) b->refused++;
            return SSC_E_MALFORMED;
        }
        if (f == 1) {
            if (wt != WT_LEN || (seen_suid & 1)) {
                zero(o, sizeof(*o));
                if (b->refused < 0xffffffffu) b->refused++;
                return SSC_E_MALFORMED;
            }
            seen_suid |= 1;
            if (rd_len(&r, &s) || dec_suid(&s, &env)) {
                zero(o, sizeof(*o));
                if (b->refused < 0xffffffffu) b->refused++;
                return SSC_E_MALFORMED;
            }
        } else if (f == 2) {
            struct ev e = {0};
            if (wt != WT_LEN || rd_len(&r, &s) || dec_event(&s, &e)) {
                zero(o, sizeof(*o));
                if (b->refused < 0xffffffffu) b->refused++;
                return SSC_E_MALFORMED;
            }
            ++total_ev;
            if (e.msg_id == SSC_MSGID_STD_SENSOR_EVENT) {
                struct ssc_accel_sample tmp = {0};
                int rc = decode_accel_one(&pending, &e, now, &tmp);
                if (rc == SSC_OK) {
                    *o = tmp;
                    ++got_data;
                } else {
                    last_err = rc;
                }
            } else if (!is_control_msgid(e.msg_id)) {
                last_err = SSC_E_WRONG_EVENT;
            }
        } else if (rd_skip(&r, wt)) {
            zero(o, sizeof(*o));
            if (b->refused < 0xffffffffu) b->refused++;
            return SSC_E_MALFORMED;
        }
    }
    if (!seen_suid || !total_ev) {
        zero(o, sizeof(*o));
        if (b->refused < 0xffffffffu) b->refused++;
        return SSC_E_MALFORMED;
    }
    if (!suid_eq(&env, b->suid.low, b->suid.high)) {
        zero(o, sizeof(*o));
        if (b->refused < 0xffffffffu) b->refused++;
        return SSC_E_WRONG_SUID;
    }
    if (data_events) *data_events = got_data;
    if (got_data > 0) {
        b->last_timestamp = pending.last_timestamp;
        if (b->accepted < 0xffffffffu) b->accepted += got_data;
        return SSC_OK;
    }
    if (b->refused < 0xffffffffu) b->refused++;
    return last_err;
}

int ssc_decode_accel_event(struct ssc_accel_binding *b, const uint8_t *p, size_t n,
                           uint64_t now, struct ssc_accel_sample *o)
{
    unsigned data_events = 0;
    int rc = ssc_decode_accel_events(b, p, n, now, o, &data_events);
    if (rc == SSC_OK && o->status < 1) {
        zero(o, sizeof(*o));
        return SSC_E_STATUS;
    }
    return rc;
}

static uint16_t rd_le16(const uint8_t *p)
{
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_le32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t rd_le64(const uint8_t *p)
{
    return (uint64_t)rd_le32(p) | ((uint64_t)rd_le32(p + 4) << 32);
}

size_t sns_qmi_encode_client_req(uint8_t *out, size_t cap, uint16_t txn_id,
                                 const uint8_t *pb, size_t pb_len)
{
    if (!out || !pb || pb_len > 1000) return 0;
    size_t tlv1_bytes = 3 + 2 + pb_len;
    size_t total = 7 + tlv1_bytes;
    if (total > cap) return 0;

    out[0] = 0x00; /* QMI request */
    out[1] = (uint8_t)(txn_id & 0xffu);
    out[2] = (uint8_t)(txn_id >> 8);
    out[3] = (uint8_t)(SNS_QMI_MSG_CLIENT & 0xffu);
    out[4] = (uint8_t)(SNS_QMI_MSG_CLIENT >> 8);
    out[5] = (uint8_t)(tlv1_bytes & 0xffu);
    out[6] = (uint8_t)(tlv1_bytes >> 8);
    out[7] = 0x01; /* payload TLV */
    out[8] = (uint8_t)((2 + pb_len) & 0xffu);
    out[9] = (uint8_t)((2 + pb_len) >> 8);
    out[10] = (uint8_t)(pb_len & 0xffu);
    out[11] = (uint8_t)(pb_len >> 8);
    for (size_t i = 0; i < pb_len; ++i) out[12 + i] = pb[i];
    return total;
}

int sns_qmi_decode_resp(const uint8_t *pkt, size_t len, uint16_t *txn_id,
                        uint16_t *qmi_err, uint32_t *sns_result, uint64_t *client_id)
{
    if (!pkt || len < 7 || pkt[0] != 0x02) return SSC_E_MALFORMED;
    uint16_t msg_id = rd_le16(pkt + 3);
    uint16_t body_len = rd_le16(pkt + 5);
    if (msg_id != SNS_QMI_MSG_CLIENT || 7u + body_len > len) return SSC_E_MALFORMED;
    if (txn_id) *txn_id = rd_le16(pkt + 1);
    if (qmi_err) *qmi_err = 0;
    if (sns_result) *sns_result = 0;
    if (client_id) *client_id = 0;

    for (size_t at = 7; at + 3 <= 7u + body_len;) {
        uint8_t tag = pkt[at];
        uint16_t tlen = rd_le16(pkt + at + 1);
        at += 3;
        if (tlen > 7u + body_len - at) return SSC_E_MALFORMED;
        if (tag == 0x02 && tlen == 4 && qmi_err) {
            uint16_t res = rd_le16(pkt + at);
            uint16_t err = rd_le16(pkt + at + 2);
            *qmi_err = res ? (err ? err : 1) : 0;
        } else if (tag == 0x10 && tlen == 8 && client_id) {
            *client_id = rd_le64(pkt + at);
        } else if (tag == 0x11 && tlen == 4 && sns_result) {
            *sns_result = rd_le32(pkt + at);
        }
        at += tlen;
    }
    return SSC_OK;
}

int sns_qmi_decode_ind(const uint8_t *pkt, size_t len, uint16_t *msg_id,
                       uint64_t *client_id, const uint8_t **pb_out, size_t *pb_len)
{
    if (!pkt || !pb_out || !pb_len || len < 7 || pkt[0] != 0x04) return SSC_E_MALFORMED;
    uint16_t mid = rd_le16(pkt + 3);
    uint16_t body_len = rd_le16(pkt + 5);
    if ((mid != SNS_QMI_MSG_REPORT && mid != SNS_QMI_MSG_JUMBO) || 7u + body_len > len)
        return SSC_E_MALFORMED;
    if (msg_id) *msg_id = mid;
    if (client_id) *client_id = 0;
    *pb_out = 0;
    *pb_len = 0;

    for (size_t at = 7; at + 3 <= 7u + body_len;) {
        uint8_t tag = pkt[at];
        uint16_t tlen = rd_le16(pkt + at + 1);
        at += 3;
        if (tlen > 7u + body_len - at) return SSC_E_MALFORMED;
        if (tag == 0x01 && tlen == 8 && client_id) {
            *client_id = rd_le64(pkt + at);
        } else if (tag == 0x02 && tlen >= 2) {
            uint16_t plen = rd_le16(pkt + at);
            if ((size_t)plen + 2 > tlen) return SSC_E_MALFORMED;
            *pb_out = pkt + at + 2;
            *pb_len = plen;
        }
        at += tlen;
    }
    return *pb_out ? SSC_OK : SSC_E_MALFORMED;
}
