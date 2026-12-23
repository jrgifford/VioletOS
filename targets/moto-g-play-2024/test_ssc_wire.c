#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "ssc_wire.h"

static void test_suid_roundtrip(void)
{
    uint8_t req[128];
    size_t req_len = 0;
    assert(ssc_encode_suid_lookup_req(req, sizeof(req), &req_len, "accel", 5, 1) == SSC_OK);
    assert(req_len > 20);

    uint8_t qpkt[256];
    size_t qlen = sns_qmi_encode_client_req(qpkt, sizeof(qpkt), 7, req, req_len);
    assert(qlen == 12 + req_len);
    assert(qpkt[0] == 0x00 && qpkt[1] == 7 && qpkt[3] == 0x20 && qpkt[7] == 0x01);

    /* Synthetic SNS_CLIENT_RESP_V01 with client_id=0x1122334455667788 */
    const uint8_t resp[] = {
        0x02, 0x07, 0x00, 0x20, 0x00, 25, 0x00,
        0x02, 4, 0, 0, 0, 0, 0,
        0x10, 8, 0, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        0x11, 4, 0, 0, 0, 0, 0,
    };
    uint16_t txn = 0, qerr = 9;
    uint32_t sres = 9;
    uint64_t cid = 0;
    assert(sns_qmi_decode_resp(resp, sizeof(resp), &txn, &qerr, &sres, &cid) == SSC_OK);
    assert(txn == 7 && qerr == 0 && sres == 0 && cid == 0x1122334455667788ull);

    /* Synthetic SUID event bundled alongside DISCOVERY_DONE control event (769). */
    const uint8_t suid_pb[] = {
        /* suid = lookup SUID */
        0x0a, 18,
        0x09, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        0x11, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab, 0xab,
        /* event 1: SUID_EVENT (768) for "accel" -> (1, 2) */
        0x12, 43,
        0x0d, 0x00, 0x03, 0x00, 0x00,
        0x11, 1, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 27,
        0x0a, 5, 'a', 'c', 'c', 'e', 'l',
        0x12, 18,
        0x09, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
        0x11, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01,
        /* event 2: SUID_DISCOVERY_DONE (769) */
        0x12, 16,
        0x0d, 0x01, 0x03, 0x00, 0x00,
        0x11, 2, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 0,
    };
    struct ssc_suid out = {0, 0};
    assert(ssc_decode_suid_event(suid_pb, sizeof(suid_pb), "accel", 5, &out) == SSC_OK);
    assert(out.low == 0x8877665544332211ull);
    assert(out.high == 0x01ffeeddccbbaa99ull);
}

static void test_stream_req_and_accel_decode(void)
{
    const struct ssc_suid accel_suid = {0x1111222233334444ull, 0x5555666677778888ull};
    uint8_t sreq[96];
    size_t slen = 0;
    assert(ssc_encode_accel_stream_req(sreq, sizeof(sreq), &slen, &accel_suid, 0x41c80000u) == SSC_OK);
    assert(slen > 30);

    /* QMI indication wrapping one control event (768) + one accel event (1025).
     * data = [0.0f, -0.5f (0xbf000000), +9.80665f (0x411ce80a)], status = 3 */
    const uint8_t pb[] = {
        0x0a, 18,
        0x09, 0x44, 0x44, 0x33, 0x33, 0x22, 0x22, 0x11, 0x11,
        0x11, 0x88, 0x88, 0x77, 0x77, 0x66, 0x66, 0x55, 0x55,
        /* event 1: physical config (768) */
        0x12, 16,
        0x0d, 0x00, 0x03, 0x00, 0x00,
        0x11, 10, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 0,
        /* event 2: std sensor event (1025 = 0x401) */
        0x12, 33,
        0x0d, 0x01, 0x04, 0x00, 0x00,
        0x11, 20, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 17,
        0x0d, 0x00, 0x00, 0x00, 0x00,
        0x0d, 0x00, 0x00, 0x00, 0xbf,
        0x0d, 0x0a, 0xe8, 0x1c, 0x41,
        0x10, 0x03,
    };
    uint8_t ind[256] = {
        0x04, 0x00, 0x00, 0x21, 0x00, 0, 0,
        0x01, 8, 0, 1, 0, 0, 0, 0, 0, 0, 0,
        0x02, 0, 0, 0, 0,
    };
    uint16_t tlv2_len = (uint16_t)(2 + sizeof(pb));
    uint16_t qbody_len = (uint16_t)(11 + 3 + tlv2_len);
    ind[5] = (uint8_t)(qbody_len & 0xffu);
    ind[6] = (uint8_t)(qbody_len >> 8);
    ind[19] = (uint8_t)(tlv2_len & 0xffu);
    ind[20] = (uint8_t)(tlv2_len >> 8);
    ind[21] = (uint8_t)(sizeof(pb) & 0xffu);
    ind[22] = (uint8_t)(sizeof(pb) >> 8);
    memcpy(ind + 23, pb, sizeof(pb));

    uint16_t mid = 0;
    uint64_t cid = 0;
    const uint8_t *pb_out = NULL;
    size_t pb_len = 0;
    assert(sns_qmi_decode_ind(ind, 7 + qbody_len, &mid, &cid, &pb_out, &pb_len) == SSC_OK);
    assert(mid == SNS_QMI_MSG_REPORT && cid == 1 && pb_len == sizeof(pb));

    struct ssc_accel_binding b;
    assert(ssc_accel_bind(&b, &accel_suid, UINT64_MAX) == SSC_OK);

    struct ssc_accel_sample s;
    unsigned evs = 0;
    assert(ssc_decode_accel_events(&b, pb_out, pb_len, UINT64_MAX, &s, &evs) == SSC_OK);
    assert(evs == 1 && s.status == 3 && s.timestamp == 20);
    assert(s.xyz_um_s2[0] == 0);
    assert(s.xyz_um_s2[1] == -500000);
    assert(s.xyz_um_s2[2] >= 9806640 && s.xyz_um_s2[2] <= 9806660);

    /* Replay of timestamp 20 must fail cleanly. */
    assert(ssc_decode_accel_events(&b, pb_out, pb_len, UINT64_MAX, &s, &evs) == SSC_E_REPLAY);

    /* ATTR_EVENT decoding extracts NUL-trimmed sensor name attribute (attr_id=0). */
    const uint8_t attr_pb[] = {
        0x0a, 18,
        0x09, 0x44, 0x44, 0x33, 0x33, 0x22, 0x22, 0x11, 0x11,
        0x11, 0x88, 0x88, 0x77, 0x77, 0x66, 0x66, 0x55, 0x55,
        0x12, 32,
        0x0d, 128, 0, 0, 0,
        0x11, 5, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 16,
        0x0a, 14,
        0x08, 0x00,
        0x12, 10,
        0x0a, 8, 0x12, 6, 's', 't', 'k', '8', '3', 0,
    };
    char cname[16];
    assert(ssc_decode_attr_name(attr_pb, sizeof(attr_pb), cname, sizeof(cname)) == SSC_OK);
    assert(strcmp(cname, "stk83") == 0);
}

static void test_rejected_reports_preserve_accel_state(void)
{
    const struct ssc_suid suid = {0x1111222233334444ull, 0x5555666677778888ull};
    const uint8_t valid[] = {
        0x0a, 18,
        0x09, 0x44, 0x44, 0x33, 0x33, 0x22, 0x22, 0x11, 0x11,
        0x11, 0x88, 0x88, 0x77, 0x77, 0x66, 0x66, 0x55, 0x55,
        0x12, 33,
        0x0d, 0x01, 0x04, 0x00, 0x00,
        0x11, 20, 0, 0, 0, 0, 0, 0, 0,
        0x1a, 17,
        0x0d, 0x00, 0x00, 0x00, 0x00,
        0x0d, 0x00, 0x00, 0x00, 0xbf,
        0x0d, 0x0a, 0xe8, 0x1c, 0x41,
        0x10, 0x03,
    };
    uint8_t wrong_suid[sizeof(valid)], malformed[sizeof(valid) + 1];
    memcpy(wrong_suid, valid, sizeof(valid));
    wrong_suid[3] ^= 1;
    memcpy(malformed, valid, sizeof(valid));
    malformed[sizeof(valid)] = 0; /* Invalid tag after an otherwise valid reading. */
    const struct {
        const uint8_t *data;
        size_t len;
        int error;
    } cases[] = {
        {wrong_suid, sizeof(wrong_suid), SSC_E_WRONG_SUID},
        {malformed, sizeof(malformed), SSC_E_MALFORMED},
        {valid + 20, sizeof(valid) - 20, SSC_E_MALFORMED}, /* Missing envelope SUID. */
    };

    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
        struct ssc_accel_binding b;
        struct ssc_accel_sample sample;
        unsigned events = 99;
        assert(ssc_accel_bind(&b, &suid, UINT64_MAX) == SSC_OK);
        assert(ssc_decode_accel_events(&b, cases[i].data, cases[i].len,
                                       UINT64_MAX, &sample, &events) == cases[i].error);
        assert(b.last_timestamp == 0 && b.accepted == 0 && b.refused == 1);
        assert(events == 0 && sample.timestamp == 0 && sample.status == 0);
        for (unsigned axis = 0; axis < 3; ++axis) assert(sample.xyz_um_s2[axis] == 0);

        /* A rejected report must not make this legitimate reading look like a replay. */
        assert(ssc_decode_accel_events(&b, valid, sizeof(valid), UINT64_MAX,
                                       &sample, &events) == SSC_OK);
        assert(events == 1 && sample.timestamp == 20 && sample.status == 3);
        assert(sample.xyz_um_s2[1] == -500000);
        assert(b.last_timestamp == 20 && b.accepted == 1 && b.refused == 1);
        assert(ssc_decode_accel_events(&b, valid, sizeof(valid), UINT64_MAX,
                                       &sample, &events) == SSC_E_REPLAY);
    }
}

int main(void)
{
    test_suid_roundtrip();
    test_stream_req_and_accel_decode();
    test_rejected_reports_preserve_accel_state();
    printf("ssc_wire: ok\n");
    return 0;
}
