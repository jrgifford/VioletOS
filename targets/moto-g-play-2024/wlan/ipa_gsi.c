#include "ipa_gsi.h"
#ifdef FOGONA_METER
extern int fg_admit_ip(uint32_t len, int tx);
#endif
#include "memory.h"
#include <string.h>

#ifdef FOGONA_RADIO
#ifndef FG_HOST_TEST
extern void fg_radio_log(const char *event, unsigned long detail);
extern uint32_t fg_ipa_rpm_diag(void);
extern unsigned long read_counter(void);
extern unsigned long read_cntfrq(void);
#endif
#endif

static uint64_t ipa_now_ticks(void)
{
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    return (uint64_t)read_counter();
#elif defined(FG_HOST_TEST)
    extern unsigned long fg_modem_now_ms(void);
    return (uint64_t)fg_modem_now_ms() * 1000ull;
#else
    return 0ull;
#endif
}

static uint32_t ipa_ticks_to_us(uint64_t dt, uint64_t *freq_cache)
{
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    uint64_t freq = *freq_cache;
    if (freq == 0ull) {
        freq = (uint64_t)read_cntfrq();
        *freq_cache = freq;
    }
    if (freq == 0ull) return 0u;
    uint64_t us = ((dt / freq) * 1000000ull) +
                  (((dt % freq) * 1000000ull) / freq);
    return (us > 0xffffffffull) ? 0xffffffffu : (uint32_t)us;
#else
    (void)freq_cache;
    return (dt > 0xffffffffull) ? 0xffffffffu : (uint32_t)dt;
#endif
}

_Static_assert(sizeof(struct FgGsiTre) == 16u, "GSI TRE must be 16 bytes");
_Static_assert(sizeof(struct FgGsiEvent) == 16u, "GSI Event must be 16 bytes");

enum {
    GSI_CHANNEL_TYPE_GPI   = 0x2u,
    GSI_EVT_TYPE_GPI       = 0x2u,
    FG_IPA_RING_STRIDE     = 4096u,

    DMA_OFF_TX_RINGS       = 0x00000u,
    DMA_OFF_EV_RINGS       = DMA_OFF_TX_RINGS + FG_IPA_CH_COUNT * FG_IPA_RING_STRIDE,
    DMA_OFF_TX_BUFS        = DMA_OFF_EV_RINGS + FG_IPA_CH_COUNT * FG_IPA_RING_STRIDE,
    DMA_OFF_RX_BUFS        = DMA_OFF_TX_BUFS + FG_IPA_TX_SLOTS * FG_IPA_BUF_STRIDE,
    DMA_OFF_CMD_SCRATCH    = DMA_OFF_RX_BUFS + FG_IPA_RX_SLOTS * FG_IPA_BUF_STRIDE,
    DMA_OFF_LAN_RX_BUFS    = DMA_OFF_CMD_SCRATCH + 0x4000u,
    DMA_OFF_END            = DMA_OFF_LAN_RX_BUFS + FG_IPA_LAN_RX_SLOTS * FG_IPA_BUF_STRIDE,

    RX_SW_QUEUE_CAP        = 8u,
    QMI_SCRATCH_CAP        = 1600u,
};

_Static_assert(FG_IPA_TRE_COUNT * 16u <= FG_IPA_RING_STRIDE, "GSI TRE ring exceeds stride");
_Static_assert(FG_IPA_LAN_TRE_COUNT == FG_IPA_LAN_RX_SLOTS, "LAN RX ring/slot mismatch");
_Static_assert(FG_IPA_RX_SLOTS == FG_IPA_TRE_COUNT, "MODEM RX ring/slot mismatch");
_Static_assert(FG_IPA_TX_MAX_INFLIGHT < FG_IPA_TX_SLOTS &&
               FG_IPA_TX_MAX_INFLIGHT < FG_IPA_TRE_COUNT,
               "TX max inflight must stay below ring and slot counts");
_Static_assert((size_t)DMA_OFF_END <= (size_t)FG_IPA_DMA_MIN_BYTES &&
               (size_t)DMA_OFF_END <= (size_t)FG_IPA_DMA_BYTES,
               "IPA DMA layout exceeds arena");

struct FgIpaChannelRing {
    uint16_t head;
    uint16_t tail;
    uint16_t ev_tail;
};

struct FgIpaRxQueuedPkt {
    uint8_t mux_id;
    uint16_t len;
    uint8_t data[QMAP_MAX_PACKET_SIZE];
};

struct FgIpaState {
    struct FgIpaConfig cfg;
    struct FgIpaStats stats;
    struct FgIpaChannelRing ch[FG_IPA_CH_COUNT];
    FgQmiSendFn send_fn;
    FgQmiLookupFn lookup_fn;
    FgCellRxL3Fn rx_cb;
    FgIpaTraceFn trace_cb;

    uint16_t qmi_txn;
    uint8_t ipa_node_valid;
    uint8_t wda_node_valid;
    uint8_t hw_configured;
    uint8_t gsi_wait_tried;
    uint8_t rx_db_rung;
    uint8_t wda_attempt;
    uint8_t hw_step;
    uint8_t ap_ch_mask;
    uint8_t modem_ch_mask;
    uint8_t smp2p_tx_bits;
    uint8_t ind_peer_valid;
    uint8_t ind_reg_rx;
    uint8_t filter_rx;
    uint8_t config_rx;
    uint8_t drv_cmplt_rx;
    uint8_t drv_cmplt_parse_ok;
    uint8_t drv_cmplt_status;
    uint8_t drv_cmplt_rsp_sent;
    uint8_t ipa_rx_count;
    uint32_t ind_peer_node;
    uint32_t ind_peer_port;
    uintptr_t handoff_va;
    uint32_t last_smem_reg;
    uint32_t last_bcr;
    uint32_t loader_diag;
    uint32_t last_hw_diag;
    uint32_t tx_completed;
    uint32_t cmd_completed;
    uint32_t lan_rx_events;
    uint32_t modem_rx_events;
    uint32_t last_gsi_ch_rp;
    uint32_t last_gsi_ch_wp;
    uint32_t last_gsi_ev_rp;
    uint32_t last_gsi_ev_wp;
    uint32_t last_gsi_ch_state;
    uint32_t handoff_poll_div;
    uintptr_t last_pub_va;
    uint32_t last_pub_tx_pkts;
    uint32_t last_pub_rx_pkts;
    uint32_t last_pub_rx_drops;
    uint32_t last_pub_bus_blocks;
    uint32_t last_pub_gsi_rx_diag;
    uint8_t last_pub_state;
    uint8_t last_pub_flags;
    uint8_t post_wda_rb_pending;
    uint8_t post_wda_rb_logged;
    uint8_t awaiting_rx_rsp;
    uint32_t lat_log_cnt;
    uint64_t cntfrq;
    uint64_t last_tx_submit_ticks;
    uint64_t pending_tx_rx_start_ticks;
    uint64_t tx_submit_ticks[FG_IPA_TRE_COUNT];
    uint8_t tx_submit_armed[FG_IPA_TRE_COUNT];
    uint64_t last_poll_ticks;
    uint64_t max_poll_gap_ticks;
    uint8_t poll_ts_armed;
    uint16_t tx_buf_seq;
    uint8_t tx_batch_active;
    uint8_t tx_db_pending;
    uint8_t tx_batch_count;
    uint8_t tx_track_head;
    uint8_t rx_track_head;
    uint16_t last_lat_port;
    struct {
        uint32_t seq;
        uint16_t port;
        uint16_t pay_len;
        uint8_t valid;
    } tx_track[16], rx_track[16];

    uint8_t flt_hw_committed;
    uint8_t flt_cmd_pending;
    struct QmiIpaInstallFilterReq last_filter_req;
    struct QmiIpaInstallFilterRsp last_filter_rsp;
    struct QmiIpaFilterInstalledNotifReq last_filter_notif;

    struct FgIpaRxQueuedPkt rx_sw_q[RX_SW_QUEUE_CAP];
    uint8_t rx_sw_head;
    uint8_t rx_sw_tail;
    uint8_t rx_sw_count;

    _Alignas(8) uint8_t rx_stage[FG_IPA_BUF_STRIDE];
    _Alignas(8) uint8_t tx_stage[FG_IPA_BUF_STRIDE];
    uint8_t qmi_buf[QMI_SCRATCH_CAP];
};

static struct FgIpaState s_ipa;

static void fg_ipa_trace(const char *event, unsigned long detail)
{
    if (s_ipa.trace_cb)
        s_ipa.trace_cb(event, detail);
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    fg_radio_log(event, detail);
#endif
}

static inline void ipa_dmb(void)
{
#if defined(__aarch64__) && !defined(__APPLE__)
    __asm__ volatile("dmb sy" ::: "memory");
#else
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
}

static int modem_fatal_latched(void)
{
    if (s_ipa.stats.modem_resetting) return 1;
    if (s_ipa.handoff_va) {
        const volatile struct FgWlanHandoff *wh =
            (const volatile struct FgWlanHandoff *)s_ipa.handoff_va;
        if (wh->ready == FG_WLAN_READY && wh->modem_sampled && (wh->modem_state & 1u))
            return 1;
    }
    return 0;
}

static void latch_modem_resetting(void)
{
    s_ipa.stats.modem_resetting = 1u;
    s_ipa.stats.clock_active = 0u;
    s_ipa.stats.gsi_ready = 0u;
    s_ipa.stats.sram_initialized = 0u;
    s_ipa.stats.wda_configured = 0u;
    s_ipa.stats.wda_sent = 0u;
    s_ipa.stats.init_driver_sent = 0u;
    s_ipa.stats.init_driver_ok = 0u;
    s_ipa.stats.init_complete_sent = 0u;
    s_ipa.stats.modem_init_done = 0u;
    s_ipa.stats.flt_hw_committed = 0u;
    s_ipa.stats.filter_notif_sent = 0u;
    s_ipa.stats.endp_desc_sent = 0u;
    s_ipa.hw_configured = 0u;
    s_ipa.flt_hw_committed = 0u;
    s_ipa.gsi_wait_tried = 0u;
    s_ipa.rx_db_rung = 0u;
    s_ipa.wda_attempt = 0u;
    s_ipa.hw_step = 0u;
    s_ipa.ap_ch_mask = 0u;
    s_ipa.modem_ch_mask = 0u;
    s_ipa.stats.last_wda_err = 0u;
    s_ipa.stats.last_ipa_qmi_err = 0u;
    s_ipa.ipa_node_valid = 0u;
    s_ipa.wda_node_valid = 0u;
    s_ipa.ind_peer_valid = 0u;
    s_ipa.ind_peer_node = 0u;
    s_ipa.ind_peer_port = 0u;
    s_ipa.stats.dataplane_ready = 0u;
    s_ipa.handoff_poll_div = 0u;
    s_ipa.last_pub_va = 0u;
    s_ipa.last_pub_tx_pkts = 0u;
    s_ipa.last_pub_rx_pkts = 0u;
    s_ipa.last_pub_rx_drops = 0u;
    s_ipa.last_pub_bus_blocks = 0u;
    s_ipa.last_pub_gsi_rx_diag = 0u;
    s_ipa.last_pub_state = 0xffu;
    s_ipa.last_pub_flags = 0xffu;
    s_ipa.post_wda_rb_pending = 0u;
    s_ipa.post_wda_rb_logged = 0u;
    s_ipa.stats.reg_readback_valid = 0u;
    s_ipa.awaiting_rx_rsp = 0u;
    s_ipa.last_tx_submit_ticks = 0ull;
    s_ipa.pending_tx_rx_start_ticks = 0ull;
    s_ipa.last_poll_ticks = 0ull;
    s_ipa.max_poll_gap_ticks = 0ull;
    s_ipa.poll_ts_armed = 0u;
    s_ipa.tx_buf_seq = 0u;
    s_ipa.tx_batch_active = 0u;
    s_ipa.tx_db_pending = 0u;
    s_ipa.tx_batch_count = 0u;
    s_ipa.tx_track_head = 0u;
    s_ipa.rx_track_head = 0u;
    s_ipa.last_lat_port = 0u;
    memset(s_ipa.tx_submit_armed, 0, sizeof(s_ipa.tx_submit_armed));
    memset(s_ipa.tx_track, 0, sizeof(s_ipa.tx_track));
    memset(s_ipa.rx_track, 0, sizeof(s_ipa.rx_track));
}

static void publish_handoff_to(uintptr_t page_va);

static uint32_t current_smp2p_diag(void)
{
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    return (fg_smp2p_ipa_rx_state() & 0xffffu) | ((uint32_t)s_ipa.smp2p_tx_bits << 16);
#else
    return (uint32_t)s_ipa.smp2p_tx_bits << 16;
#endif
}

static void ipa_notify_smp2p_clock(int enabled)
{
    s_ipa.smp2p_tx_bits = enabled ? 0x3u : 0x1u;
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    fg_smp2p_ipa_set_clock(enabled ? 1 : 0);
#endif
}

static int bus_access_allowed(void)
{
    if (!s_ipa.stats.initialized) return 0;
    if (modem_fatal_latched()) {
        if (!s_ipa.stats.modem_resetting) {
            latch_modem_resetting();
            publish_handoff_to(s_ipa.handoff_va);
        }
        s_ipa.stats.bus_guard_blocks++;
        return 0;
    }
    if (!s_ipa.stats.clock_active) {
        s_ipa.stats.bus_guard_blocks++;
        return 0;
    }
    return 1;
}

static uint32_t ipa_reg_read32(uint32_t off)
{
    if (!bus_access_allowed() || off + 4u > FG_IPA_MMIO_BYTES) return 0u;
    if (s_ipa.cfg.mmio_ops && s_ipa.cfg.mmio_ops->ipa_read32)
        return s_ipa.cfg.mmio_ops->ipa_read32(s_ipa.cfg.mmio_ops->ctx, off);
    if (!s_ipa.cfg.ipa_mmio) return 0u;
    return *(volatile uint32_t *)(s_ipa.cfg.ipa_mmio + off);
}

static void ipa_reg_write32(uint32_t off, uint32_t val)
{
    if (!bus_access_allowed() || off + 4u > FG_IPA_MMIO_BYTES) return;
    if (s_ipa.cfg.mmio_ops && s_ipa.cfg.mmio_ops->ipa_write32) {
        s_ipa.cfg.mmio_ops->ipa_write32(s_ipa.cfg.mmio_ops->ctx, off, val);
        return;
    }
    if (!s_ipa.cfg.ipa_mmio) return;
    *(volatile uint32_t *)(s_ipa.cfg.ipa_mmio + off) = val;
    ipa_dmb();
}

static uint32_t gsi_reg_read32(uint32_t off)
{
    if (!bus_access_allowed() || off + 4u > FG_IPA_GSI_BYTES) return 0u;
    if (s_ipa.cfg.mmio_ops && s_ipa.cfg.mmio_ops->gsi_read32)
        return s_ipa.cfg.mmio_ops->gsi_read32(s_ipa.cfg.mmio_ops->ctx, off);
    if (!s_ipa.cfg.gsi_mmio) return 0u;
    return *(volatile uint32_t *)(s_ipa.cfg.gsi_mmio + off);
}

static void gsi_reg_write32(uint32_t off, uint32_t val)
{
    if (!bus_access_allowed() || off + 4u > FG_IPA_GSI_BYTES) return;
    if (s_ipa.cfg.mmio_ops && s_ipa.cfg.mmio_ops->gsi_write32) {
        s_ipa.cfg.mmio_ops->gsi_write32(s_ipa.cfg.mmio_ops->ctx, off, val);
        return;
    }
    if (!s_ipa.cfg.gsi_mmio) return;
    *(volatile uint32_t *)(s_ipa.cfg.gsi_mmio + off) = val;
    ipa_dmb();
}

static volatile struct FgGsiTre *ch_tre_ring_virt(uint32_t ch_id)
{
    return (volatile struct FgGsiTre *)(s_ipa.cfg.dma_virt +
           DMA_OFF_TX_RINGS + (uintptr_t)ch_id * FG_IPA_RING_STRIDE);
}

static uint64_t ch_tre_ring_iova(uint32_t ch_id)
{
    return s_ipa.cfg.dma_iova + DMA_OFF_TX_RINGS + (uint64_t)ch_id * FG_IPA_RING_STRIDE;
}

static volatile struct FgGsiEvent *ev_ring_virt(uint32_t ev_id)
{
    return (volatile struct FgGsiEvent *)(s_ipa.cfg.dma_virt +
           DMA_OFF_EV_RINGS + (uintptr_t)ev_id * FG_IPA_RING_STRIDE);
}

static uint64_t ev_ring_iova(uint32_t ev_id)
{
    return s_ipa.cfg.dma_iova + DMA_OFF_EV_RINGS + (uint64_t)ev_id * FG_IPA_RING_STRIDE;
}

static uint8_t *tx_slot_virt(uint16_t idx)
{
    return (uint8_t *)(s_ipa.cfg.dma_virt + DMA_OFF_TX_BUFS +
                       (uintptr_t)(idx % FG_IPA_TX_SLOTS) * FG_IPA_BUF_STRIDE);
}

static uint64_t tx_slot_iova(uint16_t idx)
{
    return s_ipa.cfg.dma_iova + DMA_OFF_TX_BUFS +
           (uint64_t)(idx % FG_IPA_TX_SLOTS) * FG_IPA_BUF_STRIDE;
}

static uint8_t *rx_slot_virt(uint16_t idx)
{
    return (uint8_t *)(s_ipa.cfg.dma_virt + DMA_OFF_RX_BUFS +
                       (uintptr_t)(idx % FG_IPA_RX_SLOTS) * FG_IPA_BUF_STRIDE);
}

static uint64_t rx_slot_iova(uint16_t idx)
{
    return s_ipa.cfg.dma_iova + DMA_OFF_RX_BUFS +
           (uint64_t)(idx % FG_IPA_RX_SLOTS) * FG_IPA_BUF_STRIDE;
}

static inline uint16_t ch_tre_count(uint32_t ch_id)
{
    return (ch_id == FG_IPA_CH_AP_LAN_RX) ? (uint16_t)FG_IPA_LAN_TRE_COUNT : (uint16_t)FG_IPA_TRE_COUNT;
}

static inline uint32_t ch_ring_bytes(uint32_t ch_id)
{
    return (uint32_t)ch_tre_count(ch_id) * 16u;
}

static void ipa_dma_copy_from_dev(uint8_t *dst, const volatile uint8_t *src, uint16_t len)
{
    uint16_t off = 0u;
    if ((((uintptr_t)dst | (uintptr_t)src) & 7u) == 0u) {
        const volatile uint64_t *s64 = (const volatile uint64_t *)(const volatile void *)src;
        uint64_t *d64 = (uint64_t *)(void *)dst;
        uint16_t n8 = (uint16_t)(len >> 3);
        for (uint16_t i = 0u; i < n8; ++i)
            d64[i] = s64[i];
        off = (uint16_t)(n8 << 3);
    }
    while (off < len) {
        dst[off] = src[off];
        off++;
    }
}

static void ipa_dma_copy_to_dev(volatile uint8_t *dst, const uint8_t *src, uint16_t len)
{
    uint16_t off = 0u;
    if ((((uintptr_t)dst | (uintptr_t)src) & 7u) == 0u) {
        volatile uint64_t *d64 = (volatile uint64_t *)(volatile void *)dst;
        const uint64_t *s64 = (const uint64_t *)(const void *)src;
        uint16_t n8 = (uint16_t)(len >> 3);
        for (uint16_t i = 0u; i < n8; ++i)
            d64[i] = s64[i];
        off = (uint16_t)(n8 << 3);
    }
    while (off < len) {
        dst[off] = src[off];
        off++;
    }
}

static void ipa_dma_zero_dev(volatile uint8_t *dst, uint32_t len)
{
    uint32_t off = 0u;
    if (((uintptr_t)dst & 7u) == 0u) {
        volatile uint64_t *d64 = (volatile uint64_t *)(volatile void *)dst;
        uint32_t n8 = len >> 3;
        for (uint32_t i = 0u; i < n8; ++i)
            d64[i] = 0ull;
        off = n8 << 3;
    }
    while (off < len) {
        dst[off] = 0u;
        off++;
    }
}

static uint64_t lan_rx_slot_iova(uint16_t idx)
{
    return s_ipa.cfg.dma_iova + DMA_OFF_LAN_RX_BUFS +
           (uint64_t)(idx % FG_IPA_LAN_RX_SLOTS) * FG_IPA_BUF_STRIDE;
}

static inline void ipa_put_le32(uint8_t *p, uint32_t v)
{
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static inline void ipa_put_le64(uint8_t *p, uint64_t v)
{
    ipa_put_le32(p, (uint32_t)(v & 0xffffffffu));
    ipa_put_le32(p + 4u, (uint32_t)(v >> 32));
}

static void gsi_ring_ch_doorbell(uint32_t ch_id)
{
    uint16_t n_tre = ch_tre_count(ch_id);
    uint32_t idx = s_ipa.ch[ch_id].head % n_tre;
    uint64_t db_addr = ch_tre_ring_iova(ch_id) + (uint64_t)idx * 16u;
    uint32_t db_off = ch_id * GSI_REG_DOORBELL_STRIDE;
    gsi_reg_write32(GSI_REG_CH_DOORBELL_HI_BASE + db_off, (uint32_t)(db_addr >> 32));
    gsi_reg_write32(GSI_REG_CH_DOORBELL_BASE + db_off, (uint32_t)db_addr);
}

static void gsi_ring_ev_doorbell(uint32_t ev_id, uint16_t next_unused)
{
    uint16_t n_tre = ch_tre_count(ev_id);
    uint32_t last_done = (uint32_t)((next_unused + n_tre - 1u) % n_tre);
    uint64_t db_addr = ev_ring_iova(ev_id) + (uint64_t)last_done * 16u;
    uint32_t db_off = ev_id * GSI_REG_DOORBELL_STRIDE;
    /* Hardware latches 64-bit event ring pointer on LO write, so write HI first. */
    gsi_reg_write32(GSI_REG_EV_DOORBELL_HI_BASE + db_off, (uint32_t)(db_addr >> 32));
    gsi_reg_write32(GSI_REG_EV_DOORBELL_BASE + db_off, (uint32_t)db_addr);
}

static void ipa_ep_write(uint32_t ep, uint32_t reg_base, uint32_t val)
{
    ipa_reg_write32(reg_base + ep * IPA_REG_ENDP_STRIDE, val);
}

static uint32_t ipa_ep_read(uint32_t ep, uint32_t reg_base)
{
    return ipa_reg_read32(reg_base + ep * IPA_REG_ENDP_STRIDE);
}

static void ipa_config_endpoints(void)
{
    /* AP_COMMAND_TX (ep=6): immediate command pipe routed in DMA mode to AP_LAN_RX (ep=8). */
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_CFG, 0u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_MODE,
                 (1u << 0) | ((uint32_t)FG_IPA_EP_AP_LAN_RX << 4));
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_AGGR, 0u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_HOL_EN, 0u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_DEAGGR, 0u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_RSRC_GRP, 0u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_INIT_SEQ, 0x00u);
    ipa_ep_write(FG_IPA_EP_AP_CMD_TX, IPA_REG_ENDP_STATUS, 0u);

    /* AP_LAN_RX (ep=8): receives command completion status / non-QMAP control traffic. */
    ipa_ep_write(FG_IPA_EP_AP_LAN_RX, IPA_REG_ENDP_INIT_CFG, 0u);
    ipa_ep_write(FG_IPA_EP_AP_LAN_RX, IPA_REG_ENDP_INIT_AGGR, 0u);
    ipa_ep_write(FG_IPA_EP_AP_LAN_RX, IPA_REG_ENDP_INIT_HOL_EN, 0u);
    ipa_ep_write(FG_IPA_EP_AP_LAN_RX, IPA_REG_ENDP_INIT_RSRC_GRP, 0u);
    ipa_ep_write(FG_IPA_EP_AP_LAN_RX, IPA_REG_ENDP_STATUS, 0u);

    /* AP_MODEM_TX (ep=1): QMAP 4B header (`mux_id` @ byte 1 BE, `pkt_len` @ +2), deaggr QMAP.
     * STATUS_EN=1 targeting MODEM_AP_RX (ep=10) lets exception/QMAP cmd status route to modem. */
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_CFG, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_NAT, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HDR,
                 4u | (1u << 6) | (2u << 20));
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HDR_EXT,
                 (1u << 0) | (1u << 1) | (1u << 3) | (2u << 10));
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HDR_MASK, 0x00ff0000u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_MODE, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_AGGR,
                 (2u << 0) | (6u << 2));
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HOL_EN, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_DEAGGR, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_RSRC_GRP, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_SEQ, 0x0806u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_STATUS,
                 1u | ((uint32_t)FG_IPA_EP_MODEM_AP_RX << 1));

    /* AP_MODEM_RX (ep=9): QMAP v1 RX framing (`hdr_len=4`, `HDR_MASK` byte 1, `aggr_en=0`). */
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_CFG, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HDR,
                 4u | (1u << 6) | (1u << 7) | (1u << 19) | (2u << 20));
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HDR_EXT,
                 (1u << 0) | (1u << 1) | (1u << 3));
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HDR_MASK, 0xff000000u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_AGGR, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HOL_EN, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_RSRC_GRP, 0u);
    ipa_ep_write(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_STATUS, 0u);
}

static int gsi_wait_field(uint32_t reg_off, uint32_t mask, uint32_t expected)
{
    if (!bus_access_allowed()) return 0;
    if (s_ipa.cfg.mmio_ops) return (gsi_reg_read32(reg_off) & mask) == expected;
    for (uint32_t i = 0u; i < 10000u; i++) {
        if ((gsi_reg_read32(reg_off) & mask) == expected) return 1;
        ipa_dmb();
    }
    return 0;
}

static int gsi_program_channel_and_event(uint32_t ch_id, int toward_ipa)
{
    uint64_t ev_iova = ev_ring_iova(ch_id);
    uint64_t ch_iova = ch_tre_ring_iova(ch_id);
    uint32_t ev_off = ch_id * GSI_REG_EV_STRIDE;
    uint32_t ch_off = ch_id * GSI_REG_CH_STRIDE;

    s_ipa.ch[ch_id].head = 0u;
    s_ipa.ch[ch_id].tail = 0u;
    s_ipa.ch[ch_id].ev_tail = 0u;
    if (ch_id == FG_IPA_CH_AP_MODEM_TX) s_ipa.tx_buf_seq = 0u;
    uint32_t ring_bytes = ch_ring_bytes(ch_id);

    /* Match Linux gsi_channel_setup_one(): ALLOCATE first, then program context, then START. */
    gsi_reg_write32(GSI_REG_EV_CH_CMD, (GSI_EVT_CMD_ALLOCATE << 24) | ch_id);
    if (!s_ipa.cfg.mmio_ops &&
        !gsi_wait_field(GSI_REG_EV_CNTXT_0_BASE + ev_off, 0x00f00000u, 0x00100000u)) {
        fg_ipa_trace("ipa: gsi ev fail ", ch_id);
        return 0;
    }

    gsi_reg_write32(GSI_REG_EV_CNTXT_0_BASE + ev_off,
                    GSI_EVT_TYPE_GPI | (1u << 16) | (16u << 24));
    gsi_reg_write32(GSI_REG_EV_CNTXT_1_BASE + ev_off, ring_bytes);
    gsi_reg_write32(GSI_REG_EV_CNTXT_2_BASE + ev_off, (uint32_t)ev_iova);
    gsi_reg_write32(GSI_REG_EV_CNTXT_3_BASE + ev_off, (uint32_t)(ev_iova >> 32));
    gsi_reg_write32(GSI_REG_EV_CNTXT_8_BASE + ev_off, 0u);
    for (uint32_t r = 0x24u; r <= 0x34u; r += 4u)
        gsi_reg_write32(GSI_REG_EV_CNTXT_0_BASE + ev_off + r, 0u);
    gsi_ring_ev_doorbell(ch_id, 0u);

    gsi_reg_write32(GSI_REG_CH_CMD, (GSI_CH_CMD_ALLOCATE << 24) | ch_id);
    if (!s_ipa.cfg.mmio_ops &&
        !gsi_wait_field(GSI_REG_CH_CNTXT_0_BASE + ch_off, 0x00f00000u, 0x00100000u)) {
        fg_ipa_trace("ipa: gsi alloc fail ", ch_id);
        return 0;
    }

    gsi_reg_write32(GSI_REG_CH_CNTXT_0_BASE + ch_off,
                    GSI_CHANNEL_TYPE_GPI | ((toward_ipa ? 1u : 0u) << 3) |
                    (ch_id << 14) | (16u << 24));
    gsi_reg_write32(GSI_REG_CH_CNTXT_1_BASE + ch_off, ring_bytes);
    gsi_reg_write32(GSI_REG_CH_CNTXT_2_BASE + ch_off, (uint32_t)ch_iova);
    gsi_reg_write32(GSI_REG_CH_CNTXT_3_BASE + ch_off, (uint32_t)(ch_iova >> 32));
    gsi_reg_write32(GSI_REG_CH_QOS_BASE + ch_off,
                    (ch_id == FG_IPA_CH_AP_CMD_TX) ? 15u : (1u << 10));
    /* SM6225 per-channel TLV FIFO counts (`ipa_data-v4.2.c`, `sm6225_ipa_utils.c`). */
    static const uint8_t k_ch_tlv_max[FG_IPA_CH_COUNT] = { 8u, 20u, 6u, 6u };
    uint32_t tlv_max = (ch_id < FG_IPA_CH_COUNT) ? (uint32_t)k_ch_tlv_max[ch_id] : 6u;

    /* struct gsi_channel_scratch_gpi: word1=0, word2=0, word3[31:16]=max_out, word4[31:16]=thresh. */
    gsi_reg_write32(GSI_REG_CH_SCRATCH_0_BASE + ch_off, 0u);
    gsi_reg_write32(GSI_REG_CH_SCRATCH_1_BASE + ch_off, 0u);
    gsi_reg_write32(GSI_REG_CH_SCRATCH_2_BASE + ch_off, (tlv_max * 16u) << 16);
    {
        uint32_t scr3 = gsi_reg_read32(GSI_REG_CH_SCRATCH_3_BASE + ch_off);
        gsi_reg_write32(GSI_REG_CH_SCRATCH_3_BASE + ch_off,
                        (scr3 & 0xffffu) | ((2u * 16u) << 16));
    }

    gsi_reg_write32(GSI_REG_CH_CMD, (GSI_CH_CMD_START << 24) | ch_id);
    if (!s_ipa.cfg.mmio_ops &&
        !gsi_wait_field(GSI_REG_CH_CNTXT_0_BASE + ch_off, 0x00f00000u, 0x00200000u)) {
        fg_ipa_trace("ipa: gsi start fail ", ch_id);
        return 0;
    }

    return 1;
}

static int gsi_alloc_modem_channel(uint32_t modem_ch_id)
{
    /* IPA v4.2 hardware workaround (Linux drivers/net/ipa/gsi.c):
     * AP must allocate modem GSI channels (EE=1, ch 0..3) via GENERIC_CMD
     * before QMI_IPA_INIT_DRIVER, or modem ipa_hal asserts on GSI status. */
    uint32_t glob_en = gsi_reg_read32(GSI_REG_CNTXT_GLOB_EN);
    gsi_reg_write32(GSI_REG_CNTXT_GLOB_EN, glob_en | 0x2u);
    gsi_reg_write32(GSI_REG_CNTXT_GLOB_CLR, 0x2u);

    uint32_t scr = gsi_reg_read32(GSI_REG_CNTXT_SCRATCH_0);
    gsi_reg_write32(GSI_REG_CNTXT_SCRATCH_0, scr & ~0xe0u);

    uint32_t cmd = (GSI_GENERIC_ALLOCATE_CH & 0x1fu) |
                   ((modem_ch_id & 0x1fu) << 5) |
                   ((GSI_EE_MODEM & 0xfu) << 10);
    gsi_reg_write32(GSI_REG_GENERIC_CMD, cmd);

    if (s_ipa.cfg.mmio_ops) {
        gsi_reg_write32(GSI_REG_CNTXT_GLOB_EN, glob_en);
        return 1;
    }

    int ok = gsi_wait_field(GSI_REG_CNTXT_GLOB_STTS, 0x2u, 0x2u);
    if (ok) gsi_reg_write32(GSI_REG_CNTXT_GLOB_CLR, 0x2u);
    gsi_reg_write32(GSI_REG_CNTXT_GLOB_EN, glob_en);
    return ok;
}

static void gsi_prime_rx_channel(uint32_t ch_id)
{
    volatile struct FgGsiTre *ring = ch_tre_ring_virt(ch_id);
    uint16_t count = (uint16_t)(ch_tre_count(ch_id) - 1u);
    int is_lan = (ch_id == FG_IPA_CH_AP_LAN_RX);

    for (uint16_t i = 0u; i < count; i++) {
        ring[i].addr = is_lan ? lan_rx_slot_iova(i) : rx_slot_iova(i);
        ring[i].len_opcode = FG_IPA_BUF_STRIDE;
        ring[i].reserved = 0u;
        ring[i].flags = ((uint32_t)GSI_RE_XFER << GSI_TRE_TYPE_SHIFT) | GSI_TRE_FLAG_IEOT;
    }
    s_ipa.ch[ch_id].head = count;
    s_ipa.ch[ch_id].tail = 0u;
    s_ipa.ch[ch_id].ev_tail = 0u;
    ipa_dmb();
    /* Do NOT ring RX channel doorbell before QMI_IPA_INIT_DRIVER completes (resets SM6225). */
    if (s_ipa.stats.modem_init_done) {
        s_ipa.rx_db_rung = 1u;
        gsi_ring_ch_doorbell(ch_id);
    }
}

static void ipa_ring_primed_rx_doorbells_once(void)
{
    if (!s_ipa.rx_db_rung && s_ipa.stats.modem_init_done &&
        s_ipa.hw_configured && bus_access_allowed()) {
        s_ipa.rx_db_rung = 1u;
        ipa_dmb();
        gsi_ring_ch_doorbell(FG_IPA_CH_AP_LAN_RX);
        gsi_ring_ch_doorbell(FG_IPA_CH_AP_MODEM_RX);
    }
}

static void ipa_zero_sram_range(uint32_t sram_base, uint32_t off, uint32_t size)
{
    for (uint32_t i = 0u; i + 4u <= size; i += 4u)
        ipa_reg_write32(sram_base + off + i, 0u);
}

static void ipa_init_sram_canaries_and_zero(void)
{
    /* SM6225 IPA v4.2 ipa-shared SRAM begins at +0x7000 inside FG_IPA_MMIO_PA
     * (`0x05847000..0x05848fff`). Zero only table/modem partitions and write the
     * 13 `0xdeadbeef` guard canaries so QMI_IPA_INIT_DRIVER validation passes. */
    const uint32_t base = 0x7000u;
    const uint32_t canary = 0xdeadbeefu;
    static const struct { uint16_t off; uint8_t count; } canaries[] = {
        { 0x0288u, 2u }, /* V4_FILTER_HASHED */
        { 0x0290u, 2u }, /* V4_FILTER */
        { 0x0310u, 2u }, /* V6_FILTER_HASHED */
        { 0x0318u, 2u }, /* V6_FILTER */
        { 0x0398u, 2u }, /* V4_ROUTE_HASHED */
        { 0x03a0u, 2u }, /* V4_ROUTE */
        { 0x0420u, 2u }, /* V6_ROUTE_HASHED */
        { 0x0428u, 2u }, /* V6_ROUTE */
        { 0x04a8u, 2u }, /* MODEM_HEADER */
        { 0x05f0u, 2u }, /* MODEM_PROC_CTX */
        { 0x09f8u, 2u }, /* PDN_CONFIG */
        { 0x0a50u, 2u }, /* STATS_QUOTA_MODEM */
        { 0x2000u, 1u }, /* END_MARKER */
    };

    if (!bus_access_allowed()) return;

    ipa_zero_sram_range(base, FG_IPA_MEM_V4_FLT_OFF, 0x0078u);
    ipa_zero_sram_range(base, FG_IPA_MEM_V6_FLT_OFF, 0x0078u);
    ipa_zero_sram_range(base, FG_IPA_MEM_V4_RT_OFF, 0x0078u);
    ipa_zero_sram_range(base, FG_IPA_MEM_V6_RT_OFF, 0x0078u);
    ipa_zero_sram_range(base, FG_IPA_MEM_MODEM_HDR_OFF, FG_IPA_MEM_MODEM_HDR_SIZE);
    ipa_zero_sram_range(base, FG_IPA_MEM_MODEM_PROC_OFF, FG_IPA_MEM_MODEM_PROC_SIZE);
    ipa_zero_sram_range(base, FG_IPA_MEM_AP_PROC_OFF, FG_IPA_MEM_AP_PROC_SIZE);
    ipa_zero_sram_range(base, 0x09f8u, 0x0050u); /* PDN_CONFIG */
    ipa_zero_sram_range(base, FG_IPA_MEM_STATS_QUOTA_OFF, FG_IPA_MEM_STATS_QUOTA_SIZE);
    ipa_zero_sram_range(base, FG_IPA_MEM_MODEM_OFF, FG_IPA_MEM_MODEM_SIZE);

    for (unsigned i = 0u; i < sizeof(canaries) / sizeof(canaries[0]); ++i) {
        uint32_t off = canaries[i].off;
        for (unsigned c = 0u; c < canaries[i].count; ++c) {
            off -= 4u;
            ipa_reg_write32(base + off, canary);
        }
    }
}

static uint32_t current_rpm_diag(void)
{
#if defined(FOGONA_RADIO) && !defined(FG_HOST_TEST)
    return fg_ipa_rpm_diag();
#else
    return 0u;
#endif
}

static inline uint64_t ipa_fltrt_tbl_addr_sys(uint64_t iova)
{
    return ((iova >> 3) << 7) | 1ull;
}

static uint32_t ipa_cmd_read_ev_rp(void);
static int ipa_cmd_push_tre(uint64_t payload_iova, uint16_t opcode, int ieot);
static void ipa_cmd_doorbell_and_wait(uint32_t prev_rp);

static uint32_t build_qmi_rx_diag_word(void)
{
    uint32_t flags = (s_ipa.ind_reg_rx ? (1u << 0) : 0u) |
                     (s_ipa.filter_rx ? (1u << 1) : 0u) |
                     (s_ipa.config_rx ? (1u << 2) : 0u) |
                     (s_ipa.drv_cmplt_rx ? (1u << 3) : 0u) |
                     (s_ipa.drv_cmplt_parse_ok ? (1u << 4) : 0u) |
                     (s_ipa.drv_cmplt_status ? (1u << 5) : 0u) |
                     (s_ipa.drv_cmplt_rsp_sent ? (1u << 6) : 0u) |
                     (s_ipa.flt_hw_committed ? (1u << 7) : 0u);
    return flags |
           (((uint32_t)s_ipa.ipa_rx_count & 0xffu) << 8) |
           ((s_ipa.ind_peer_port & 0xffffu) << 16);
}

static uint32_t build_qmi_diag_word(void)
{
    uint32_t flags = (s_ipa.ipa_node_valid ? (1u << 8) : 0u) |
                     (s_ipa.stats.init_driver_sent ? (1u << 9) : 0u) |
                     (s_ipa.stats.init_driver_ok ? (1u << 10) : 0u) |
                     (s_ipa.stats.init_complete_sent ? (1u << 11) : 0u) |
                     (s_ipa.stats.modem_init_done ? (1u << 12) : 0u) |
                     (s_ipa.wda_node_valid ? (1u << 13) : 0u) |
                     (s_ipa.stats.wda_sent ? (1u << 14) : 0u) |
                     (s_ipa.stats.wda_configured ? (1u << 15) : 0u);
    return ((uint32_t)s_ipa.hw_step << 24) |
           ((uint32_t)(s_ipa.ap_ch_mask & 0xfu) << 20) |
           ((uint32_t)(s_ipa.modem_ch_mask & 0xfu) << 16) |
           flags |
           (s_ipa.stats.ipa_svc_id & 0xffu);
}

static uint32_t build_gsi_rx_diag_word(void)
{
    uint32_t tx_c = (s_ipa.tx_completed > 0xffu) ? 0xffu : s_ipa.tx_completed;
    uint32_t lan_c = (s_ipa.lan_rx_events > 0xffu) ? 0xffu : s_ipa.lan_rx_events;
    uint32_t mdm_c = (s_ipa.modem_rx_events > 0xffu) ? 0xffu : s_ipa.modem_rx_events;
    uint32_t cmd_c = (s_ipa.cmd_completed > 0xffu) ? 0xffu : s_ipa.cmd_completed;
    return (tx_c << 24) | (lan_c << 16) | (mdm_c << 8) | cmd_c;
}

static uint32_t pack_gsi_slot_byte(uint32_t ptr_lo, uint64_t ring_base, uint32_t ring_bytes)
{
    uint32_t base_lo = (uint32_t)(ring_base & 0xffffffffu);
    if (!s_ipa.hw_configured) return 0xffu;
    if (ptr_lo >= base_lo && ptr_lo < base_lo + ring_bytes)
        return ((ptr_lo - base_lo) / 16u) & 0x7fu;
    return (ptr_lo == 0u) ? 0xfeu : 0xffu;
}

static void sample_gsi_diag_words(void)
{
    if (!s_ipa.hw_configured || !bus_access_allowed())
        return;

    uint32_t ch_rp_w = 0u, ch_wp_w = 0u, ev_rp_w = 0u, ev_wp_w = 0u, st_w = 0u;
    for (uint32_t c = 0u; c < FG_IPA_CH_COUNT; ++c) {
        uint32_t ch_off = c * GSI_REG_CH_STRIDE;
        uint32_t ev_off = c * GSI_REG_EV_STRIDE;
        uint64_t ch_base = ch_tre_ring_iova(c);
        uint64_t ev_base = ev_ring_iova(c);
        uint32_t ring_bytes = ch_ring_bytes(c);

        uint32_t ch_c0 = gsi_reg_read32(GSI_REG_CH_CNTXT_0_BASE + ch_off);
        uint32_t ch_rp = gsi_reg_read32(GSI_REG_CH_CNTXT_4_BASE + ch_off);
        uint32_t ch_wp = gsi_reg_read32(GSI_REG_CH_CNTXT_6_BASE + ch_off);
        uint32_t ev_c0 = gsi_reg_read32(GSI_REG_EV_CNTXT_0_BASE + ev_off);
        uint32_t ev_rp = gsi_reg_read32(GSI_REG_EV_CNTXT_4_BASE + ev_off);
        uint32_t ev_wp = gsi_reg_read32(GSI_REG_EV_CNTXT_6_BASE + ev_off);

        ch_rp_w |= pack_gsi_slot_byte(ch_rp, ch_base, ring_bytes) << (c * 8u);
        ch_wp_w |= pack_gsi_slot_byte(ch_wp, ch_base, ring_bytes) << (c * 8u);
        ev_rp_w |= pack_gsi_slot_byte(ev_rp, ev_base, ring_bytes) << (c * 8u);
        ev_wp_w |= pack_gsi_slot_byte(ev_wp, ev_base, ring_bytes) << (c * 8u);
        st_w |= (((ch_c0 >> 20) & 0xfu) << (c * 4u)) |
                (((ev_c0 >> 20) & 0xfu) << (16u + c * 4u));
    }
    s_ipa.last_gsi_ch_rp = ch_rp_w;
    s_ipa.last_gsi_ch_wp = ch_wp_w;
    s_ipa.last_gsi_ev_rp = ev_rp_w;
    s_ipa.last_gsi_ev_wp = ev_wp_w;
    s_ipa.last_gsi_ch_state = st_w;
}

static void poll_channel_events(uint32_t ch_id);

static void ipa_submit_hdr_and_table_init(void)
{
    /* Match Linux ipa_mem_setup() + ipa_table_setup(): initialize IPA local
     * header, routing, and filter tables via AP_COMMAND_TX (ch=1) before
     * QMI_IPA_INIT_DRIVER. Uses DMA_OFF_CMD_SCRATCH (16 KiB). */
    uint8_t *scratch = (uint8_t *)(s_ipa.cfg.dma_virt + DMA_OFF_CMD_SCRATCH);
    uint64_t scratch_iova = s_ipa.cfg.dma_iova + DMA_OFF_CMD_SCRATCH;
    uint32_t baddr = (s_ipa.last_smem_reg == 0u) ? 0u : s_ipa.stats.sram_baddr;
    struct FgIpaChannelRing *cr = &s_ipa.ch[FG_IPA_CH_AP_CMD_TX];
    volatile struct FgGsiTre *ring = ch_tre_ring_virt(FG_IPA_CH_AP_CMD_TX);
    uint16_t next;

    if (!bus_access_allowed()) return;

    memset(scratch, 0, 0x3000u);

    uint64_t zero_iova = scratch_iova + 0x1000u;
    uint64_t empty_addr = ipa_fltrt_tbl_addr_sys(zero_iova);
    memset(scratch + 0x1000u, 0, 512u);

    uint8_t *dflt_rt = scratch + 0x1600u;
    uint64_t dflt_rt_iova = scratch_iova + 0x1600u;
    memset(dflt_rt, 0, 320u);
    ipa_put_le64(dflt_rt, 0x0020ull | ((uint64_t)FG_IPA_EP_AP_MODEM_RX << 16) | (1ull << 47));

    uint8_t *rt_tbl = scratch + 0x1400u;
    uint64_t rt_iova = scratch_iova + 0x1400u;
    for (unsigned i = 0u; i < 15u; ++i)
        ipa_put_le64(rt_tbl + i * 8u, (i == 8u) ? ipa_fltrt_tbl_addr_sys(dflt_rt_iova) : empty_addr);

    /* SM6225 hw_idx=8 pipe table: ep_flt_bitmap = (1<<0)|(1<<1)|(1<<3)|(1<<4)|(1<<7) = 0x9b,
     * header = 0x9b << 1 = 0x136; dense slots [1..5] map to pipes {0, 1, 3, 4, 7}. */
    uint8_t *flt_tbl = scratch + 0x1500u;
    uint64_t flt_iova = scratch_iova + 0x1500u;
    ipa_put_le64(flt_tbl + 0u, 0x9bull << 1);
    for (unsigned i = 1u; i <= 5u; ++i)
        ipa_put_le64(flt_tbl + i * 8u, empty_addr);

    uint8_t *c0 = scratch + 0x000u;
    ipa_put_le64(c0 + 0u, zero_iova);
    ipa_put_le32(c0 + 8u, (FG_IPA_MEM_MODEM_HDR_SIZE & 0xfffu) |
                          (((baddr + FG_IPA_MEM_MODEM_HDR_OFF) & 0xffffu) << 12));

    const struct {
        uint16_t opcode;
        uint16_t size;
        uint32_t off;
        uint64_t tbl_iova;
    } tbl_cmds[4] = {
        { IPA_CMD_IP_V4_ROUTING_INIT, 0x78u, FG_IPA_MEM_V4_RT_OFF,  rt_iova  },
        { IPA_CMD_IP_V6_ROUTING_INIT, 0x78u, FG_IPA_MEM_V6_RT_OFF,  rt_iova  },
        { IPA_CMD_IP_V4_FILTER_INIT,  48u,   FG_IPA_MEM_V4_FLT_OFF, flt_iova },
        { IPA_CMD_IP_V6_FILTER_INIT,  48u,   FG_IPA_MEM_V6_FLT_OFF, flt_iova },
    };

    (void)next;
    (void)cr;
    (void)ring;
    uint32_t prev_rp = ipa_cmd_read_ev_rp();
    if (ipa_cmd_push_tre(scratch_iova + 0x000u, IPA_CMD_HDR_INIT_LOCAL, 0) < 0)
        return;

    for (unsigned i = 0u; i < 4u; ++i) {
        uint8_t *cp = scratch + 0x020u * (i + 1u);
        uint64_t fl = ((uint64_t)(tbl_cmds[i].size & 0xfffu) << 28) |
                      ((uint64_t)((baddr + tbl_cmds[i].off) & 0xffffu) << 40);
        ipa_put_le64(cp + 0u, 0ull);
        ipa_put_le64(cp + 8u, fl);
        ipa_put_le64(cp + 16u, tbl_cmds[i].tbl_iova);
        if (ipa_cmd_push_tre(scratch_iova + 0x020u * (i + 1u), tbl_cmds[i].opcode, (i == 3u)) < 0)
            break;
    }

    ipa_cmd_doorbell_and_wait(prev_rp);
}

static uint32_t ipa_cmd_read_ev_rp(void)
{
    return gsi_reg_read32(GSI_REG_EV_CNTXT_4_BASE +
                          FG_IPA_CH_AP_CMD_TX * GSI_REG_EV_STRIDE);
}

static int ipa_cmd_push_tre(uint64_t payload_iova, uint16_t opcode, int ieot)
{
    struct FgIpaChannelRing *cr = &s_ipa.ch[FG_IPA_CH_AP_CMD_TX];
    volatile struct FgGsiTre *ring = ch_tre_ring_virt(FG_IPA_CH_AP_CMD_TX);
    uint16_t n_tre = ch_tre_count(FG_IPA_CH_AP_CMD_TX);
    uint16_t next = (uint16_t)((cr->head + 1u) % n_tre);
    if (next == cr->tail) return -1;
    ring[cr->head].addr = payload_iova;
    ring[cr->head].len_opcode = opcode;
    ring[cr->head].reserved = 0u;
    ring[cr->head].flags = ((uint32_t)GSI_RE_IMMD_CMD << GSI_TRE_TYPE_SHIFT) |
                           (ieot ? GSI_TRE_FLAG_IEOT : GSI_TRE_FLAG_CHAIN);
    cr->head = next;
    return 0;
}

static void ipa_cmd_doorbell_and_wait(uint32_t prev_rp)
{
    ipa_dmb();
    gsi_ring_ch_doorbell(FG_IPA_CH_AP_CMD_TX);

    if (!s_ipa.cfg.mmio_ops) {
        uint32_t ev_base_lo = (uint32_t)(ev_ring_iova(FG_IPA_CH_AP_CMD_TX) & 0xffffffffu);
        uint32_t ring_bytes = ch_ring_bytes(FG_IPA_CH_AP_CMD_TX);
        for (unsigned tries = 0u; tries < 100000u; ++tries) {
            uint32_t rp = ipa_cmd_read_ev_rp();
            if (rp != prev_rp && rp >= ev_base_lo && rp < ev_base_lo + ring_bytes)
                break;
        }
        poll_channel_events(FG_IPA_CH_AP_CMD_TX);
    }
}

static unsigned ipa_encode_hw_flt_rule(uint8_t *dst, unsigned cap,
                                       const struct QmiIpaFilterRuleSpec *r,
                                       uint32_t rule_id)
{
    static const uint8_t k_meq32_bits[4] = { 5u, 6u, 3u, 4u };
    uint8_t eqs[32], ops[64];
    unsigned eq_n = 0u, op_n = 0u, meq_slot = 0u;
    unsigned eq_pad, op_pad, total;
    uint16_t hw_eq_bitmap = 0u;
    uint64_t hdr, rt_idx, rid;

    if (!dst || !r) return 0u;

    if (r->tos_eq_present || (r->rule_eq_bitmap & 0x0001u)) {
        hw_eq_bitmap |= (1u << 0);
        eqs[eq_n++] = r->tos_eq;
    }
    if (r->protocol_eq_present || (r->rule_eq_bitmap & 0x0002u)) {
        hw_eq_bitmap |= (1u << 1);
        eqs[eq_n++] = r->protocol_eq;
    }
    for (unsigned i = 0u; i < r->num_offset_meq_32 && meq_slot < 4u && eq_n < sizeof(eqs) && op_n + 8u <= sizeof(ops); ++i) {
        hw_eq_bitmap |= (1u << k_meq32_bits[meq_slot++]);
        eqs[eq_n++] = r->offset_meq_32[i].offset;
        ipa_put_le32(ops + op_n, r->offset_meq_32[i].mask);
        ipa_put_le32(ops + op_n + 4u, r->offset_meq_32[i].value);
        op_n += 8u;
    }
    for (unsigned i = 0u; i < r->num_ihl_offset_meq_32 && meq_slot < 4u && eq_n < sizeof(eqs) && op_n + 8u <= sizeof(ops); ++i) {
        hw_eq_bitmap |= (1u << k_meq32_bits[meq_slot++]);
        eqs[eq_n++] = r->ihl_offset_meq_32[i].offset;
        ipa_put_le32(ops + op_n, r->ihl_offset_meq_32[i].mask);
        ipa_put_le32(ops + op_n + 4u, r->ihl_offset_meq_32[i].value);
        op_n += 8u;
    }
    if (r->metadata_eq_present && meq_slot < 4u && eq_n < sizeof(eqs) && op_n + 8u <= sizeof(ops)) {
        hw_eq_bitmap |= (1u << k_meq32_bits[meq_slot++]);
        eqs[eq_n++] = r->metadata_eq.offset;
        ipa_put_le32(ops + op_n, r->metadata_eq.mask);
        ipa_put_le32(ops + op_n + 4u, r->metadata_eq.value);
        op_n += 8u;
    }

    if (eq_n == 0u) {
        /* Unconditional / catch-all SM6225 IPA v4.2 rule: eq_bitmap = bit 5, 8B eq=0, 8B op=0. */
        hw_eq_bitmap = 0x0020u;
        eq_pad = 8u;
        op_pad = 8u;
    } else {
        eq_pad = (eq_n + 7u) & ~7u;
        op_pad = (op_n + 7u) & ~7u;
    }

    total = 8u + eq_pad + op_pad;
    if (total > cap) return 0u;

    rt_idx = r->is_route_tbl_idx_valid ? (uint64_t)(r->route_table_index & 0x1fu) : 8ull;
    rid = (uint64_t)((r->is_rule_id_valid ? r->rule_id : rule_id) & 0x3ffu);
    hdr = (uint64_t)hw_eq_bitmap |
          (((uint64_t)r->filter_action & 0x3ull) << 16) |
          (rt_idx << 21) |
          (1ull << 26) | /* retain_hdr */
          (rid << 32);

    memset(dst, 0, total);
    ipa_put_le64(dst, hdr);
    if (eq_n > 0u) memcpy(dst + 8u, eqs, eq_n);
    if (op_n > 0u) memcpy(dst + 8u + eq_pad, ops, op_n);
    return total;
}

static unsigned ipa_build_hw_flt_list(uint8_t *buf, unsigned cap, uint64_t buf_iova,
                                      const struct QmiIpaInstallFilterReq *req,
                                      const struct QmiIpaInstallFilterRsp *rsp,
                                      int32_t want_ip_type)
{
    unsigned off = 0u, count = 0u;
    if (cap < 272u) return 0u;
    for (unsigned i = 0u; i < req->rule_count; ++i) {
        const struct QmiIpaFilterRuleSpec *r = &req->rules[i];
        uint32_t rid = (i < rsp->handle_count) ? rsp->filter_handles[i] : (uint32_t)(i + 1u);
        unsigned n;
        if (r->ip_type != want_ip_type) continue;
        n = ipa_encode_hw_flt_rule(buf + off, cap - off - 264u, r, rid);
        if (n == 0u) break;
        off += n;
        count++;
    }
    if (count > 0u)
        memset(buf + off, 0, 264u); /* 8B zero rule terminator + 256B prefetch tail */
    (void)buf_iova;
    return count;
}

static void ipa_commit_tx_flt_rules(const struct QmiIpaInstallFilterReq *req,
                                    const struct QmiIpaInstallFilterRsp *rsp)
{
    uint8_t *scratch;
    uint64_t scratch_iova, zero_tbl, v4_tbl, v6_tbl;
    uint32_t baddr, prev_rp, flush_bits = 0u;
    unsigned v4_cnt, v6_cnt, cmd_idx = 0u;
    uint16_t opcodes[3];
    uint64_t cmd_iovas[3];
    int clear_all;

    if (!req || !rsp || !s_ipa.cfg.dma_virt || !s_ipa.stats.sram_initialized || !bus_access_allowed())
        return;

    scratch = (uint8_t *)(s_ipa.cfg.dma_virt + DMA_OFF_CMD_SCRATCH);
    scratch_iova = s_ipa.cfg.dma_iova + DMA_OFF_CMD_SCRATCH;
    baddr = (s_ipa.last_smem_reg == 0u) ? 0u : s_ipa.stats.sram_baddr;
    zero_tbl = ipa_fltrt_tbl_addr_sys(scratch_iova + 0x1000u);

    v4_cnt = ipa_build_hw_flt_list(scratch + 0x1800u, 0x1000u, scratch_iova + 0x1800u,
                                   req, rsp, QMI_IPA_IP_V4);
    v6_cnt = ipa_build_hw_flt_list(scratch + 0x2800u, 0x1000u, scratch_iova + 0x2800u,
                                   req, rsp, QMI_IPA_IP_V6);
    clear_all = (req->rule_count == 0u);

    v4_tbl = (v4_cnt > 0u) ? ipa_fltrt_tbl_addr_sys(scratch_iova + 0x1800u) : zero_tbl;
    v6_tbl = (v6_cnt > 0u) ? ipa_fltrt_tbl_addr_sys(scratch_iova + 0x2800u) : zero_tbl;

    if (v4_cnt > 0u || clear_all) {
        uint8_t *cp = scratch + 0x0c0u + 0x020u * cmd_idx;
        ipa_put_le64(scratch + 0x3800u, v4_tbl);
        ipa_put_le64(cp + 0u, (8ull << 16) | ((uint64_t)((baddr + FG_IPA_MEM_V4_FLT_OFF + 16u) & 0xffffu) << 32));
        ipa_put_le64(cp + 8u, scratch_iova + 0x3800u);
        opcodes[cmd_idx] = IPA_CMD_DMA_SHARED_MEM;
        cmd_iovas[cmd_idx] = scratch_iova + 0x0c0u + 0x020u * cmd_idx;
        cmd_idx++;
        flush_bits |= 0x01u;
    }
    if (v6_cnt > 0u || clear_all) {
        uint8_t *cp = scratch + 0x0c0u + 0x020u * cmd_idx;
        ipa_put_le64(scratch + 0x3808u, v6_tbl);
        ipa_put_le64(cp + 0u, (8ull << 16) | ((uint64_t)((baddr + FG_IPA_MEM_V6_FLT_OFF + 16u) & 0xffffu) << 32));
        ipa_put_le64(cp + 8u, scratch_iova + 0x3808u);
        opcodes[cmd_idx] = IPA_CMD_DMA_SHARED_MEM;
        cmd_iovas[cmd_idx] = scratch_iova + 0x0c0u + 0x020u * cmd_idx;
        cmd_idx++;
        flush_bits |= 0x10u;
    }
    if (cmd_idx == 0u) return;

    {
        uint8_t *cp = scratch + 0x0c0u + 0x020u * cmd_idx;
        ipa_put_le64(cp + 0u, ((uint64_t)(IPA_REG_FILT_ROUT_HASH_FL & 0xffffu) << 16) |
                              ((uint64_t)flush_bits << 32));
        ipa_put_le64(cp + 8u, (uint64_t)flush_bits);
        opcodes[cmd_idx] = IPA_CMD_REGISTER_WRITE;
        cmd_iovas[cmd_idx] = scratch_iova + 0x0c0u + 0x020u * cmd_idx;
        cmd_idx++;
    }

    prev_rp = ipa_cmd_read_ev_rp();
    for (unsigned i = 0u; i < cmd_idx; ++i) {
        if (ipa_cmd_push_tre(cmd_iovas[i], opcodes[i], (i + 1u == cmd_idx)) < 0)
            return;
    }
    ipa_cmd_doorbell_and_wait(prev_rp);
    s_ipa.flt_hw_committed = 1u;
    s_ipa.stats.flt_hw_committed = 1u;
}

static void ipa_hw_trace(uint32_t step)
{
    s_ipa.hw_step = (uint8_t)(step & 0xffu);
    if (s_ipa.handoff_va) {
        volatile struct FgIpaHandoff *ih =
            (volatile struct FgIpaHandoff *)(s_ipa.handoff_va + FG_IPA_HANDOFF_OFFSET);
        ih->clock_active = s_ipa.stats.clock_active;
        ih->modem_resetting = s_ipa.stats.modem_resetting;
        ih->rpm_diag = current_rpm_diag();
        ih->smem_reg = s_ipa.last_smem_reg;
        ih->bcr_val = s_ipa.last_bcr;
        ih->loader_diag = s_ipa.loader_diag;
        ih->qmi_diag = build_qmi_diag_word();
        ih->hw_diag = s_ipa.last_hw_diag;
        ih->smp2p_diag = current_smp2p_diag();
        ih->qmi_rx_diag = build_qmi_rx_diag_word();
        ih->gsi_ch_rp = s_ipa.last_gsi_ch_rp;
        ih->gsi_ch_wp = s_ipa.last_gsi_ch_wp;
        ih->gsi_ev_rp = s_ipa.last_gsi_ev_rp;
        ih->gsi_ev_wp = s_ipa.last_gsi_ev_wp;
        ih->gsi_ch_state = s_ipa.last_gsi_ch_state;
        ih->gsi_rx_diag = build_gsi_rx_diag_word();
        ih->state = 0x100u | (step & 0xffu);
        ipa_dmb();
        ih->magic = FG_IPA_HANDOFF_MAGIC;
        ipa_dmb();
    }
    fg_ipa_trace("ipa: hw step ", step);
}

static void ipa_program_hardware(void)
{
    uint32_t smem_reg, bcr, comp_cfg, gsi_stts;
    int ch_ok = 1;
    static const struct { uint8_t min; uint8_t max; } src_rsrc[5] = {
        { 3u, 63u }, { 3u, 3u }, { 10u, 10u }, { 1u, 1u }, { 5u, 5u },
    };
    static const struct { uint8_t min; uint8_t max; } dst_rsrc[2] = {
        { 3u, 3u }, { 1u, 63u },
    };

    if (!bus_access_allowed() || s_ipa.hw_configured) return;

    if (!s_ipa.gsi_wait_tried) {
        ipa_hw_trace(0x01u);
        smem_reg = ipa_reg_read32(IPA_REG_SHARED_MEM_SIZE);
        s_ipa.last_smem_reg = smem_reg;
        fg_ipa_trace("ipa: smem_reg ", smem_reg);
        s_ipa.stats.sram_baddr = ((smem_reg >> 16) & 0xffffu) * 8u;
        s_ipa.stats.sram_size = (smem_reg & 0xffffu) * 8u;
        /* Live SM6225 returns 0x00000415 (`baddr = 0`); only fallback when whole reg is 0. */
        if (smem_reg == 0u) s_ipa.stats.sram_baddr = FG_IPA_SRAM_BADDR_FALLBACK;
        if (s_ipa.stats.sram_size == 0u) s_ipa.stats.sram_size = FG_IPA_SRAM_BYTES;

        ipa_hw_trace(0x20u);
        bcr = ipa_reg_read32(IPA_REG_BCR);
        s_ipa.last_bcr = bcr;
        fg_ipa_trace("ipa: bcr ", bcr);
        ipa_reg_write32(IPA_REG_BCR, 0u);

        ipa_hw_trace(0x03u);
        ipa_reg_write32(IPA_REG_CLKON_CFG, (1u << 28) | (1u << 29));
        comp_cfg = ipa_reg_read32(IPA_REG_COMP_CFG);
        ipa_reg_write32(IPA_REG_COMP_CFG, comp_cfg | (1u << 7) | (1u << 8) | (1u << 15));
        ipa_reg_write32(IPA_REG_QSB_MAX_WRITES, 8u);
        ipa_reg_write32(IPA_REG_QSB_MAX_READS, 12u);
        ipa_reg_write32(IPA_REG_FILT_ROUT_HASH_EN, 0u);
        ipa_reg_write32(IPA_REG_FILT_ROUT_HASH_FL, 0u);
        ipa_reg_write32(IPA_REG_IDLE_IND_CFG, 256u);
        /* AGGR_GRANULARITY is GENMASK(8, 4) on IPA v4.2 (`ipa_reg-v4.2.c`): 15 => 500 us @ 32 KHz. */
        ipa_reg_write32(IPA_REG_COUNTER_CFG, 15u << 4);
        /* Clear PA_MASK_EN (BIT(12)) to permit HOLB drop (`ipa_main.c`, `sm6225_ipa_utils.c`). */
        ipa_reg_write32(IPA_REG_TX_CFG, ipa_reg_read32(IPA_REG_TX_CFG) & ~(1u << 12));
        ipa_reg_write32(IPA_REG_LOCAL_PKT_PROC, s_ipa.stats.sram_baddr + FG_IPA_MEM_MODEM_PROC_OFF);
        ipa_reg_write32(IPA_REG_ROUTE, (uint32_t)FG_IPA_EP_AP_LAN_RX << 1);
        for (uint32_t i = 0u; i < 5u; ++i) {
            ipa_reg_write32(IPA_REG_SRC_RSRC_GRP_01 + i * IPA_REG_SRC_RSRC_STRIDE,
                            (uint32_t)src_rsrc[i].min | ((uint32_t)src_rsrc[i].max << 8));
        }
        for (uint32_t i = 0u; i < 2u; ++i) {
            ipa_reg_write32(IPA_REG_DST_RSRC_GRP_01 + i * IPA_REG_DST_RSRC_STRIDE,
                            (uint32_t)dst_rsrc[i].min | ((uint32_t)dst_rsrc[i].max << 8));
        }

        ipa_hw_trace(0x05u);
        gsi_stts = gsi_reg_read32(GSI_REG_STATUS);
        if ((gsi_stts & 1u) == 0u && !s_ipa.cfg.mmio_ops) {
            (void)gsi_wait_field(GSI_REG_STATUS, 1u, 1u);
            gsi_stts = gsi_reg_read32(GSI_REG_STATUS);
        }
        s_ipa.gsi_wait_tried = 1u;
        fg_ipa_trace("ipa: gsi_stts ", gsi_stts);
    } else {
        gsi_stts = gsi_reg_read32(GSI_REG_STATUS);
    }

    if ((gsi_stts & 1u) == 0u) {
        s_ipa.stats.gsi_ready = 0u;
        s_ipa.stats.sram_initialized = 0u;
        return;
    }

    ipa_hw_trace(0x06u);
    ipa_config_endpoints();

    ipa_hw_trace(0x07u);
    /* Pure polled dataplane: mask and clear all host IPA/GSI IRQs to prevent GIC storms. */
    ipa_reg_write32(IPA_REG_IRQ_EN, 0u);
    ipa_reg_write32(IPA_REG_IRQ_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_CNTXT_INTSET, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_TYPE_IRQ_MSK, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_SRC_CH_IRQ_MSK, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_SRC_EV_IRQ_MSK, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_IEOB_MSK, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_IEOB_MSK_HI, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_GLOB_EN, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_GSI_EN, 0u);
    gsi_reg_write32(GSI_REG_CNTXT_SRC_CH_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_CNTXT_SRC_EV_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_CNTXT_IEOB_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_CNTXT_GLOB_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_CNTXT_GSI_CLR, 0xffffffffu);
    gsi_reg_write32(GSI_REG_ERROR_LOG, 0u);

    s_ipa.ap_ch_mask = 0u;
    s_ipa.modem_ch_mask = 0u;
    ipa_hw_trace(0x08u);
    if (gsi_program_channel_and_event(FG_IPA_CH_AP_MODEM_TX, 1)) s_ipa.ap_ch_mask |= (1u << 0);
    else ch_ok = 0;
    ipa_hw_trace(0x09u);
    if (gsi_program_channel_and_event(FG_IPA_CH_AP_CMD_TX, 1)) s_ipa.ap_ch_mask |= (1u << 1);
    else ch_ok = 0;
    ipa_hw_trace(0x0au);
    if (gsi_program_channel_and_event(FG_IPA_CH_AP_LAN_RX, 0)) s_ipa.ap_ch_mask |= (1u << 2);
    else ch_ok = 0;
    ipa_hw_trace(0x0bu);
    if (gsi_program_channel_and_event(FG_IPA_CH_AP_MODEM_RX, 0)) s_ipa.ap_ch_mask |= (1u << 3);
    else ch_ok = 0;
    for (uint32_t mch = 0u; mch < 4u; ++mch) {
        if (gsi_alloc_modem_channel(mch)) {
            s_ipa.modem_ch_mask |= (uint8_t)(1u << mch);
        } else {
            fg_ipa_trace("ipa: gsi modem ch fail ", mch);
        }
    }
    s_ipa.hw_configured = 1u;
    if (!ch_ok) {
        s_ipa.stats.gsi_ready = 0u;
        s_ipa.stats.sram_initialized = 0u;
        return;
    }

    ipa_hw_trace(0x0cu);
    gsi_prime_rx_channel(FG_IPA_CH_AP_LAN_RX);
    gsi_prime_rx_channel(FG_IPA_CH_AP_MODEM_RX);

    ipa_hw_trace(0x0du);
    ipa_init_sram_canaries_and_zero();
    if (s_ipa.ap_ch_mask & (1u << FG_IPA_CH_AP_CMD_TX))
        ipa_submit_hdr_and_table_init();
    s_ipa.stats.sram_initialized = 1u;
    s_ipa.stats.gsi_ready = 1u;
    sample_gsi_diag_words();
    fg_ipa_trace("ipa: hw init ok ", 1u);
}

static uint32_t sample_hw_diag_word(void)
{
    if (!s_ipa.hw_configured || !bus_access_allowed())
        return s_ipa.last_hw_diag;
    uint32_t gsi_err = gsi_reg_read32(GSI_REG_ERROR_LOG);
    uint32_t uc_rsp = ipa_reg_read32(0x700cu) & 0xffu;
    uint32_t uc_st = ipa_reg_read32(0x701cu) & 0xffu;
    uint32_t ipa_irq = ipa_reg_read32(IPA_REG_IRQ_STTS);
    s_ipa.last_hw_diag = (gsi_err & 0xffffu) |
                         ((uc_rsp & 0xfu) << 16) |
                         ((uc_st & 0xfu) << 20) |
                         ((ipa_irq & 0xffu) << 24);
    return s_ipa.last_hw_diag;
}

static void publish_handoff_impl(uintptr_t page_va, int force_diag)
{
    volatile struct FgIpaHandoff *ih;
    uint32_t st = 0u;
    uint32_t gsi_rx_diag = build_gsi_rx_diag_word();
    uint8_t pub_flags = (uint8_t)((s_ipa.stats.clock_active ? 1u : 0u) |
                                  (s_ipa.stats.modem_resetting ? 2u : 0u));
    int do_diag;
    if (!page_va) return;
    ih = (volatile struct FgIpaHandoff *)(page_va + FG_IPA_HANDOFF_OFFSET);
    if (s_ipa.stats.dataplane_ready) st = 4u;
    else if (s_ipa.stats.init_driver_sent || s_ipa.stats.wda_sent) st = 3u;
    else if (s_ipa.hw_configured) st = 2u;
    else if (s_ipa.stats.initialized) st = 1u;

    do_diag = force_diag || !s_ipa.stats.dataplane_ready || st != s_ipa.last_pub_state;
    if (!do_diag) {
        int changed = (page_va != s_ipa.last_pub_va) ||
                      (s_ipa.stats.tx_packets != s_ipa.last_pub_tx_pkts) ||
                      (s_ipa.stats.rx_packets != s_ipa.last_pub_rx_pkts) ||
                      (s_ipa.stats.rx_drops != s_ipa.last_pub_rx_drops) ||
                      (s_ipa.stats.bus_guard_blocks != s_ipa.last_pub_bus_blocks) ||
                      (pub_flags != s_ipa.last_pub_flags) ||
                      (gsi_rx_diag != s_ipa.last_pub_gsi_rx_diag);
        s_ipa.handoff_poll_div++;
        if ((s_ipa.handoff_poll_div & 0xffu) == 0u)
            do_diag = 1;
        else if (!changed)
            return;
    } else {
        s_ipa.handoff_poll_div = 0u;
    }
    s_ipa.last_pub_state = (uint8_t)st;
    s_ipa.last_pub_va = page_va;
    s_ipa.last_pub_tx_pkts = s_ipa.stats.tx_packets;
    s_ipa.last_pub_rx_pkts = s_ipa.stats.rx_packets;
    s_ipa.last_pub_rx_drops = s_ipa.stats.rx_drops;
    s_ipa.last_pub_bus_blocks = s_ipa.stats.bus_guard_blocks;
    s_ipa.last_pub_flags = pub_flags;
    s_ipa.last_pub_gsi_rx_diag = gsi_rx_diag;

    ih->state = st;
    ih->clock_active = s_ipa.stats.clock_active;
    ih->modem_resetting = s_ipa.stats.modem_resetting;
    ih->wda_done = s_ipa.stats.wda_configured;
    ih->ipa_qmi_done = s_ipa.stats.modem_init_done;
    ih->gsi_ready = s_ipa.stats.gsi_ready;
    ih->tx_ok = s_ipa.stats.tx_packets;
    ih->rx_ok = s_ipa.stats.rx_packets;
    ih->errors = s_ipa.stats.rx_drops + s_ipa.stats.bus_guard_blocks;
    ih->last_qmi_err = ((uint32_t)s_ipa.stats.last_wda_err << 16) | s_ipa.stats.last_ipa_qmi_err;
    ih->wda_mode = ((uint32_t)s_ipa.cfg.ep_type << 16) | (s_ipa.cfg.ep_iface_id & 0xffffu);
    if (do_diag) {
        ih->rpm_diag = current_rpm_diag();
        ih->smp2p_diag = current_smp2p_diag();
        if (s_ipa.stats.clock_active && !modem_fatal_latched()) {
            ih->hw_diag = sample_hw_diag_word();
            sample_gsi_diag_words();
        }
    }
    ih->smem_reg = s_ipa.last_smem_reg;
    ih->bcr_val = s_ipa.last_bcr;
    ih->loader_diag = s_ipa.loader_diag;
    ih->qmi_diag = build_qmi_diag_word();
    ih->qmi_rx_diag = build_qmi_rx_diag_word();
    ih->gsi_ch_rp = s_ipa.last_gsi_ch_rp;
    ih->gsi_ch_wp = s_ipa.last_gsi_ch_wp;
    ih->gsi_ev_rp = s_ipa.last_gsi_ev_rp;
    ih->gsi_ev_wp = s_ipa.last_gsi_ev_wp;
    ih->gsi_ch_state = s_ipa.last_gsi_ch_state;
    ih->gsi_rx_diag = gsi_rx_diag;
    ipa_dmb();
    ih->magic = FG_IPA_HANDOFF_MAGIC;
}

static void publish_handoff_to(uintptr_t page_va)
{
    publish_handoff_impl(page_va, 0);
}

static void refresh_dataplane_ready(void)
{
    if (!s_ipa.stats.modem_resetting && modem_fatal_latched()) {
        latch_modem_resetting();
    }
    s_ipa.stats.dataplane_ready = (uint8_t)(s_ipa.stats.initialized &&
                                            s_ipa.stats.clock_active &&
                                            !s_ipa.stats.modem_resetting &&
                                            s_ipa.stats.gsi_ready &&
                                            s_ipa.stats.sram_initialized &&
                                            s_ipa.stats.wda_configured &&
                                            s_ipa.stats.modem_init_done);
}

void fg_cell_ipa_publish_handoff(uintptr_t handoff_page_va)
{
    refresh_dataplane_ready();
    publish_handoff_impl(handoff_page_va, 1);
}

static int enqueue_sw_rx(uint8_t mux_id, const uint8_t *pkt, uint16_t len)
{
    struct FgIpaRxQueuedPkt *slot;
    if (!pkt || len == 0u || len > QMAP_MAX_PACKET_SIZE) {
        return -1;
    }
    if (s_ipa.rx_sw_count >= RX_SW_QUEUE_CAP) {
        return -1;
    }
    slot = &s_ipa.rx_sw_q[s_ipa.rx_sw_head];
    slot->mux_id = mux_id;
    slot->len = len;
    memcpy(slot->data, pkt, len);
    s_ipa.rx_sw_head = (uint8_t)((s_ipa.rx_sw_head + 1u) % RX_SW_QUEUE_CAP);
    s_ipa.rx_sw_count++;
    return 0;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((weak))
#endif
int cell_netif_rx_l3(uint8_t mux_id, const uint8_t *pkt, uint16_t len)
{
    return enqueue_sw_rx(mux_id, pkt, len);
}

static int send_qmi_buf(unsigned src_port, unsigned dst_node, unsigned dst_port, unsigned bytes)
{
    if (!bytes || !s_ipa.send_fn) return 0;
    return s_ipa.send_fn(src_port, dst_node, dst_port, s_ipa.qmi_buf, bytes) != 0 ? 1 : 0;
}

static void ipa_append_str(char *dst, unsigned *pos, unsigned cap, const char *s)
{
    while (*s && *pos + 1u < cap)
        dst[(*pos)++] = *s++;
}

static void ipa_append_u32(char *dst, unsigned *pos, unsigned cap, uint32_t v)
{
    uint32_t div = 1u;
    while (v / div >= 10u) div *= 10u;
    while (div > 0u && *pos + 1u < cap) {
        dst[(*pos)++] = (char)('0' + ((v / div) % 10u));
        div /= 10u;
    }
}

static void ipa_append_hex(char *dst, unsigned *pos, unsigned cap, uint32_t v, unsigned digits)
{
    static const char hex[] = "0123456789abcdef";
    for (unsigned i = digits; i > 0u && *pos + 1u < cap; --i)
        dst[(*pos)++] = hex[(v >> ((i - 1u) * 4u)) & 0xfu];
}

static uint16_t ipa_clip16(uint32_t v)
{
    return (v > 0xffffu) ? 0xffffu : (uint16_t)v;
}

static void ipa_track_l3_pkt(const uint8_t *pkt, uint16_t len, int is_tx, uint16_t *port_out)
{
    uint8_t ver, proto = 0u;
    uint16_t l4_off = 0u, sport, dport, doff, pay_len, port = 0u;
    uint32_t seq;

    if (!pkt || len < 20u) return;
    ver = (uint8_t)(pkt[0] >> 4);
    if (ver == 4u) {
        uint16_t ihl = (uint16_t)((pkt[0] & 0x0fu) * 4u);
        if (ihl < 20u || len < ihl) return;
        proto = pkt[9];
        l4_off = ihl;
    } else if (ver == 6u) {
        if (len < 40u) return;
        proto = pkt[6];
        l4_off = 40u;
        if (proto == 44u && len >= 48u) {
            proto = pkt[40];
            l4_off = 48u;
        }
    } else {
        return;
    }

    if (proto == 6u && len >= l4_off + 20u) {
        sport = ((uint16_t)pkt[l4_off] << 8) | pkt[l4_off + 1u];
        dport = ((uint16_t)pkt[l4_off + 2u] << 8) | pkt[l4_off + 3u];
        doff = (uint16_t)((pkt[l4_off + 12u] >> 4) * 4u);
        if (doff < 20u || l4_off + doff > len) return;
        pay_len = (uint16_t)(len - l4_off - doff);
        port = is_tx ? dport : sport;
        if (port_out) *port_out = port;
        if (pay_len > 0u || (pkt[l4_off + 13u] & 0x03u) != 0u) {
            seq = ((uint32_t)pkt[l4_off + 4u] << 24) |
                  ((uint32_t)pkt[l4_off + 5u] << 16) |
                  ((uint32_t)pkt[l4_off + 6u] << 8) |
                  (uint32_t)pkt[l4_off + 7u];
            if (is_tx) {
                for (unsigned i = 0u; i < 16u; ++i) {
                    if (s_ipa.tx_track[i].valid && s_ipa.tx_track[i].seq == seq &&
                        s_ipa.tx_track[i].port == port && s_ipa.tx_track[i].pay_len == pay_len) {
                        s_ipa.stats.tx_tcp_retrans++;
                        return;
                    }
                }
                s_ipa.tx_track[s_ipa.tx_track_head].seq = seq;
                s_ipa.tx_track[s_ipa.tx_track_head].port = port;
                s_ipa.tx_track[s_ipa.tx_track_head].pay_len = pay_len;
                s_ipa.tx_track[s_ipa.tx_track_head].valid = 1u;
                s_ipa.tx_track_head = (uint8_t)((s_ipa.tx_track_head + 1u) & 15u);
            } else {
                for (unsigned i = 0u; i < 16u; ++i) {
                    if (s_ipa.rx_track[i].valid && s_ipa.rx_track[i].seq == seq &&
                        s_ipa.rx_track[i].port == port && s_ipa.rx_track[i].pay_len == pay_len) {
                        s_ipa.stats.rx_tcp_retrans++;
                        return;
                    }
                }
                s_ipa.rx_track[s_ipa.rx_track_head].seq = seq;
                s_ipa.rx_track[s_ipa.rx_track_head].port = port;
                s_ipa.rx_track[s_ipa.rx_track_head].pay_len = pay_len;
                s_ipa.rx_track[s_ipa.rx_track_head].valid = 1u;
                s_ipa.rx_track_head = (uint8_t)((s_ipa.rx_track_head + 1u) & 15u);
            }
        }
    } else if (proto == 17u && len >= l4_off + 8u) {
        sport = ((uint16_t)pkt[l4_off] << 8) | pkt[l4_off + 1u];
        dport = ((uint16_t)pkt[l4_off + 2u] << 8) | pkt[l4_off + 3u];
        if (port_out) *port_out = is_tx ? dport : sport;
    }
}

static void ipa_maybe_log_latency(uint32_t rx_us, uint32_t prev_rx_max_us, uint32_t burst, int force)
{
    uint32_t rx_ms = (rx_us + 500u) / 1000u;
    uint32_t gap_ms = (s_ipa.stats.max_poll_gap_us + 500u) / 1000u;
    uint32_t tc_us = s_ipa.stats.tx_comp_last_us;
    uint32_t cnt = s_ipa.lat_log_cnt++;
    char msg[48];
    unsigned p = 0u;
    uint64_t packed;

    if (!force && rx_ms < 200u && tc_us < 2000u && cnt >= 8u &&
        rx_us <= prev_rx_max_us && (cnt & 0x3fu) != 0u)
        return;

    ipa_append_str(msg, &p, sizeof(msg), "ipa: c=");
    ipa_append_u32(msg, &p, sizeof(msg), tc_us);
    ipa_append_str(msg, &p, sizeof(msg), "u r=");
    ipa_append_u32(msg, &p, sizeof(msg), rx_ms);
    ipa_append_str(msg, &p, sizeof(msg), "m g=");
    ipa_append_u32(msg, &p, sizeof(msg), gap_ms);
    ipa_append_str(msg, &p, sizeof(msg), "m n=");
    ipa_append_u32(msg, &p, sizeof(msg), burst);
    ipa_append_str(msg, &p, sizeof(msg), " rt=");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.tx_tcp_retrans);
    ipa_append_str(msg, &p, sizeof(msg), "/");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.rx_tcp_retrans);
    ipa_append_str(msg, &p, sizeof(msg), " p");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.last_lat_port);
    msg[p] = 0;

    packed = ((uint64_t)ipa_clip16(tc_us) << 48) |
             ((uint64_t)ipa_clip16(s_ipa.stats.tx_tcp_retrans) << 32) |
             ((uint64_t)ipa_clip16(rx_ms) << 16) |
             (uint64_t)ipa_clip16(gap_ms);
    fg_ipa_trace(msg, (unsigned long)packed);
}

static uint16_t tx_inflight_count(void)
{
    const struct FgIpaChannelRing *cr = &s_ipa.ch[FG_IPA_CH_AP_MODEM_TX];
    return (uint16_t)((cr->head + FG_IPA_TRE_COUNT - cr->tail) % FG_IPA_TRE_COUNT);
}

static void ipa_flush_tx_doorbell(void)
{
    if (!s_ipa.tx_db_pending) return;
    if (!bus_access_allowed() || !s_ipa.stats.gsi_ready) return;
    s_ipa.tx_db_pending = 0u;
    s_ipa.tx_batch_count = 0u;
    ipa_dmb();
    gsi_ring_ch_doorbell(FG_IPA_CH_AP_MODEM_TX);
}

static int commit_tx_tre(uint16_t frame_len, uint16_t buf_slot)
{
    struct FgIpaChannelRing *cr = &s_ipa.ch[FG_IPA_CH_AP_MODEM_TX];
    volatile struct FgGsiTre *ring = ch_tre_ring_virt(FG_IPA_CH_AP_MODEM_TX);
    uint16_t next, slot_idx;
    uint64_t now_ticks;

    if (!bus_access_allowed() || !s_ipa.stats.gsi_ready) return -1;
    if (frame_len < QMAP_HEADER_SIZE || frame_len > FG_IPA_BUF_STRIDE) return -1;
    if (tx_inflight_count() >= FG_IPA_TX_MAX_INFLIGHT) return -2;
    next = (uint16_t)((cr->head + 1u) % FG_IPA_TRE_COUNT);
    if (next == cr->tail) return -2;

    slot_idx = cr->head;
    ring[slot_idx].addr = tx_slot_iova(buf_slot);
    ring[slot_idx].len_opcode = frame_len;
    ring[slot_idx].reserved = 0u;
    ring[slot_idx].flags = ((uint32_t)GSI_RE_XFER << GSI_TRE_TYPE_SHIFT) | GSI_TRE_FLAG_IEOT;

    now_ticks = ipa_now_ticks();
    s_ipa.tx_submit_ticks[slot_idx] = now_ticks;
    s_ipa.tx_submit_armed[slot_idx] = 1u;
    s_ipa.last_tx_submit_ticks = now_ticks;

    cr->head = next;
    s_ipa.tx_buf_seq = (uint16_t)((buf_slot + 1u) % FG_IPA_TX_SLOTS);
    if (s_ipa.tx_batch_active) {
        s_ipa.tx_db_pending = 1u;
        if (++s_ipa.tx_batch_count >= 16u)
            ipa_flush_tx_doorbell();
    } else {
        ipa_dmb();
        gsi_ring_ch_doorbell(FG_IPA_CH_AP_MODEM_TX);
    }
    return 0;
}

static int submit_qmap_tre_frame(const uint8_t *frame, uint16_t frame_len)
{
    uint16_t buf_slot;
    if (!bus_access_allowed() || !s_ipa.stats.gsi_ready) return -1;
    if (!frame || frame_len < QMAP_HEADER_SIZE || frame_len > FG_IPA_BUF_STRIDE) return -1;
    if (tx_inflight_count() >= FG_IPA_TX_MAX_INFLIGHT) return -2;
    buf_slot = s_ipa.tx_buf_seq;
    ipa_dma_copy_to_dev(tx_slot_virt(buf_slot), frame, frame_len);
    return commit_tx_tre(frame_len, buf_slot);
}

static void handle_qmap_rx_frame(const uint8_t *raw, uint16_t len)
{
    uint8_t dl_limit = (s_ipa.stats.wda_dl_max_datagrams > 1u)
                           ? (uint8_t)(s_ipa.stats.wda_dl_max_datagrams > 255u
                                           ? 255u
                                           : s_ipa.stats.wda_dl_max_datagrams)
                           : (uint8_t)QMAP_DL_AGGR_LIMIT;
    uint16_t off = 0u;
    unsigned pkts = 0u;

    while (off < len) {
        struct QmapFrame qf;
        int rc;
        if (qmap_decode_frame(raw + off, (uint16_t)(len - off), dl_limit, &qf) < 0 ||
            qf.consumed == 0u) {
            s_ipa.stats.rx_drops++;
            return;
        }
        off = (uint16_t)(off + qf.consumed);
        pkts++;
        if (dl_limit > 1u && pkts > dl_limit) {
            s_ipa.stats.rx_drops++;
            return;
        }
        if (qf.cd_bit) {
            struct QmapFlowControlCmd cmd;
            if (qmap_decode_flow_cmd(&qf, &cmd) == 0) {
                s_ipa.stats.flow_cmds++;
                if (cmd.cmd_type == QMAP_CMD_TYPE_REQUEST) {
                    uint8_t ack_buf[QMAP_HEADER_SIZE + QMAP_CMD_FLOW_PAYLOAD_LEN];
                    uint16_t ack_len = 0u;
                    if (cmd.command_name == QMAP_CMD_FLOW_DISABLE) s_ipa.stats.tx_flow_paused = 1u;
                    else if (cmd.command_name == QMAP_CMD_FLOW_ENABLE) s_ipa.stats.tx_flow_paused = 0u;
                    cmd.cmd_type = QMAP_CMD_TYPE_ACK;
                    if (qmap_encode_flow_cmd(&cmd, ack_buf, sizeof(ack_buf), &ack_len) == 0)
                        (void)submit_qmap_tre_frame(ack_buf, ack_len);
                }
            } else {
                s_ipa.stats.rx_drops++;
            }
            continue;
        }
        if (qf.next_hdr) {
            s_ipa.stats.rx_drops++;
            continue;
        }
#ifdef FOGONA_METER
        if (!fg_admit_ip(qf.payload_len, 0)) {
            s_ipa.stats.rx_drops++;
            continue;
        }
#endif
        rc = s_ipa.rx_cb ? s_ipa.rx_cb(qf.mux_id, qf.payload, qf.payload_len)
                         : cell_netif_rx_l3(qf.mux_id, qf.payload, qf.payload_len);
        if (rc < 0) {
            s_ipa.stats.rx_drops++;
        } else {
            uint16_t rx_port = 0u;
            ipa_track_l3_pkt(qf.payload, qf.payload_len, 0, &rx_port);
            if (rx_port != 0u) s_ipa.last_lat_port = rx_port;
            s_ipa.stats.rx_packets++;
            if (s_ipa.awaiting_rx_rsp) {
                uint64_t now_ticks = ipa_now_ticks();
                uint64_t dt = (now_ticks >= s_ipa.pending_tx_rx_start_ticks)
                                  ? (now_ticks - s_ipa.pending_tx_rx_start_ticks)
                                  : 0ull;
                uint32_t us = ipa_ticks_to_us(dt, &s_ipa.cntfrq);
                uint32_t prev_max = s_ipa.stats.tx_rx_max_us;
                uint32_t burst = s_ipa.stats.tx_since_last_rx;
                s_ipa.stats.tx_rx_last_us = us;
                if (us > s_ipa.stats.tx_rx_max_us)
                    s_ipa.stats.tx_rx_max_us = us;
                s_ipa.stats.last_tx_burst_before_rx = burst;
                s_ipa.stats.tx_since_last_rx = 0u;
                s_ipa.awaiting_rx_rsp = 0u;
                ipa_maybe_log_latency(us, prev_max, burst, 0);
            }
        }
    }
}

static void poll_channel_events(uint32_t ch_id)
{
    volatile struct FgGsiEvent *ev_ring = ev_ring_virt(ch_id);
    struct FgIpaChannelRing *cr = &s_ipa.ch[ch_id];
    uint16_t n_tre = ch_tre_count(ch_id);
    uint32_t ring_bytes = ch_ring_bytes(ch_id);
    uint64_t base_lo = ev_ring_iova(ch_id) & 0xffffffffu;
    unsigned max_rounds = (ch_id == FG_IPA_CH_AP_MODEM_RX) ? 2u : 1u;
    unsigned total_drained = 0u;

    if (!bus_access_allowed()) return;

    for (unsigned round = 0u; round < max_rounds && total_drained < n_tre; ++round) {
        uint32_t rp_lo = gsi_reg_read32(GSI_REG_EV_CNTXT_4_BASE + ch_id * GSI_REG_EV_STRIDE);
        uint16_t hw_idx;
        unsigned batch_drained = 0u;

        if (rp_lo < base_lo || rp_lo >= base_lo + ring_bytes) break;
        hw_idx = (uint16_t)(((rp_lo - (uint32_t)base_lo) / 16u) % n_tre);
        if (hw_idx == cr->ev_tail) break;

        ipa_dmb();
        while (cr->ev_tail != hw_idx) {
            const volatile uint64_t *ev64 =
                (const volatile uint64_t *)(const volatile void *)&ev_ring[cr->ev_tail];
            uint64_t ev_xfer_ptr = ev64[0];
            uint16_t ev_len = (uint16_t)(ev64[1] & 0xffffu);

            if (ch_id == FG_IPA_CH_AP_MODEM_TX || ch_id == FG_IPA_CH_AP_CMD_TX) {
                uint64_t tre_base = ch_tre_ring_iova(ch_id);
                uint16_t old_tail = cr->tail;
                uint32_t retired = 0u;
                if (ev_xfer_ptr >= tre_base && ev_xfer_ptr < tre_base + ring_bytes) {
                    uint16_t tre_idx = (uint16_t)(((ev_xfer_ptr - tre_base) / 16u) % n_tre);
                    cr->tail = (uint16_t)((tre_idx + 1u) % n_tre);
                } else if (cr->tail != cr->head) {
                    cr->tail = (uint16_t)((cr->tail + 1u) % n_tre);
                }
                retired = (uint32_t)((cr->tail + n_tre - old_tail) % n_tre);
                if (ch_id == FG_IPA_CH_AP_MODEM_TX) {
                    uint64_t now_ticks = ipa_now_ticks();
                    uint32_t prev_tc_max = s_ipa.stats.tx_comp_max_us;
                    for (uint16_t t = old_tail; t != cr->tail; t = (uint16_t)((t + 1u) % n_tre)) {
                        if (s_ipa.tx_submit_armed[t]) {
                            uint64_t dt = (now_ticks >= s_ipa.tx_submit_ticks[t])
                                              ? (now_ticks - s_ipa.tx_submit_ticks[t])
                                              : 0ull;
                            uint32_t us = ipa_ticks_to_us(dt, &s_ipa.cntfrq);
                            s_ipa.tx_submit_armed[t] = 0u;
                            s_ipa.stats.tx_comp_last_us = us;
                            if (us > s_ipa.stats.tx_comp_max_us)
                                s_ipa.stats.tx_comp_max_us = us;
                        }
                    }
                    if (s_ipa.stats.tx_comp_last_us >= 2000u && s_ipa.stats.tx_comp_max_us > prev_tc_max)
                        ipa_maybe_log_latency(s_ipa.stats.tx_rx_last_us, s_ipa.stats.tx_rx_max_us,
                                              s_ipa.stats.tx_since_last_rx, 1);
                    s_ipa.tx_completed += retired;
                } else {
                    s_ipa.cmd_completed += retired;
                }
            } else {
                int is_lan = (ch_id == FG_IPA_CH_AP_LAN_RX);
                uint16_t rx_slots = is_lan ? (uint16_t)FG_IPA_LAN_RX_SLOTS : (uint16_t)FG_IPA_RX_SLOTS;
                uint64_t tre_base = ch_tre_ring_iova(ch_id);
                uint64_t rx_base = is_lan ? (s_ipa.cfg.dma_iova + DMA_OFF_LAN_RX_BUFS)
                                          : (s_ipa.cfg.dma_iova + DMA_OFF_RX_BUFS);
                volatile struct FgGsiTre *ring = ch_tre_ring_virt(ch_id);
                uint16_t old_tail = cr->tail;
                uint16_t next_tail = (uint16_t)((old_tail + 1u) % n_tre);
                uint16_t slot = (uint16_t)(old_tail % rx_slots);
                int from_tre = 0;

                if (ev_xfer_ptr >= tre_base && ev_xfer_ptr < tre_base + ring_bytes) {
                    uint16_t tre_idx = (uint16_t)(((ev_xfer_ptr - tre_base) / 16u) % n_tre);
                    uint64_t buf_iova = ring[tre_idx].addr;
                    if (buf_iova >= rx_base &&
                        buf_iova < rx_base + (uint64_t)rx_slots * FG_IPA_BUF_STRIDE) {
                        slot = (uint16_t)((buf_iova - rx_base) / FG_IPA_BUF_STRIDE);
                    }
                    if (!is_lan && tre_idx != old_tail) {
                        s_ipa.stats.rx_drops +=
                            (uint32_t)((tre_idx + n_tre - old_tail) % n_tre);
                    }
                    next_tail = (uint16_t)((tre_idx + 1u) % n_tre);
                    from_tre = 1;
                } else if (ev_xfer_ptr >= rx_base &&
                           ev_xfer_ptr < rx_base + (uint64_t)rx_slots * FG_IPA_BUF_STRIDE) {
                    slot = (uint16_t)((ev_xfer_ptr - rx_base) / FG_IPA_BUF_STRIDE);
                }

                if (is_lan) {
                    s_ipa.lan_rx_events++;
                } else {
                    s_ipa.modem_rx_events++;
                    if (ev_len == 0u || ev_len > FG_IPA_BUF_STRIDE) {
                        s_ipa.stats.rx_drops++;
                    } else {
                        ipa_dma_copy_from_dev(s_ipa.rx_stage, rx_slot_virt(slot), ev_len);
                        handle_qmap_rx_frame(s_ipa.rx_stage, ev_len);
                    }
                }

                /* Advance tail BEFORE re-enqueue so a full ring recycles on packet #1. */
                cr->tail = next_tail;
                if (from_tre) {
                    for (uint16_t t = old_tail; t != next_tail; t = (uint16_t)((t + 1u) % n_tre)) {
                        uint64_t reuse_iova = ring[t].addr;
                        uint16_t next = (uint16_t)((cr->head + 1u) % n_tre);
                        if (reuse_iova < rx_base ||
                            reuse_iova >= rx_base + (uint64_t)rx_slots * FG_IPA_BUF_STRIDE) {
                            uint16_t s = (uint16_t)(t % rx_slots);
                            reuse_iova = is_lan ? lan_rx_slot_iova(s) : rx_slot_iova(s);
                        }
                        if (next != cr->tail) {
                            ring[cr->head].addr = reuse_iova;
                            ring[cr->head].len_opcode = FG_IPA_BUF_STRIDE;
                            ring[cr->head].reserved = 0u;
                            ring[cr->head].flags = ((uint32_t)GSI_RE_XFER << GSI_TRE_TYPE_SHIFT) |
                                                   GSI_TRE_FLAG_IEOT;
                            cr->head = next;
                        }
                    }
                } else {
                    uint16_t next = (uint16_t)((cr->head + 1u) % n_tre);
                    if (next != cr->tail) {
                        ring[cr->head].addr = is_lan ? lan_rx_slot_iova(slot) : rx_slot_iova(slot);
                        ring[cr->head].len_opcode = FG_IPA_BUF_STRIDE;
                        ring[cr->head].reserved = 0u;
                        ring[cr->head].flags = ((uint32_t)GSI_RE_XFER << GSI_TRE_TYPE_SHIFT) |
                                               GSI_TRE_FLAG_IEOT;
                        cr->head = next;
                    }
                }
            }
            cr->ev_tail = (uint16_t)((cr->ev_tail + 1u) % n_tre);
            batch_drained++;
            total_drained++;
            if ((ch_id == FG_IPA_CH_AP_MODEM_RX || ch_id == FG_IPA_CH_AP_LAN_RX) &&
                s_ipa.rx_db_rung && (batch_drained & 31u) == 0u) {
                gsi_ring_ev_doorbell(ch_id, cr->ev_tail);
                ipa_dmb();
                gsi_ring_ch_doorbell(ch_id);
                batch_drained = 0u;
            }
        }

        if (batch_drained > 0u) {
            gsi_ring_ev_doorbell(ch_id, cr->ev_tail);
            if ((ch_id == FG_IPA_CH_AP_MODEM_RX || ch_id == FG_IPA_CH_AP_LAN_RX) && s_ipa.rx_db_rung) {
                ipa_dmb();
                gsi_ring_ch_doorbell(ch_id);
            }
        }
    }
}

enum {
    DPM_WAIT_TIMEOUT_POLLS  = 64u,
    WDA_RETRY_COOLDOWN_POLLS = 64u,
    WDA_MAX_RETRY_ROUNDS    = 16u,
};

struct FgDpmWdaCtrl {
    uint8_t dpm_node_valid;
    uint8_t dpm_sent;
    uint8_t dpm_done;
    uint8_t dpm_ok;
    uint8_t wda_exhausted;
    uint8_t wda_get_sent;
    uint8_t wda_get_tried;
    uint8_t wda_rounds;
    uint16_t dpm_wait_ticks;
    uint16_t wda_cooldown;
    uint16_t last_dpm_err;
    uint32_t dpm_node;
    uint32_t dpm_port;
};

static struct FgDpmWdaCtrl s_dpm_wda;

#ifdef FOGONA_RADIO
static void qrtr_rx_wda(unsigned src_node, unsigned src_port, const uint8_t *data, unsigned bytes)
{
    fg_cell_ipa_on_qmi_rx(QMI_CLIENT_WDA, src_node, src_port, data, bytes);
}

static void qrtr_rx_ipa(unsigned src_node, unsigned src_port, const uint8_t *data, unsigned bytes)
{
    fg_cell_ipa_on_qmi_rx(QMI_CLIENT_IPA, src_node, src_port, data, bytes);
}

static void qrtr_rx_dpm(unsigned src_node, unsigned src_port, const uint8_t *data, unsigned bytes)
{
    fg_cell_ipa_on_qmi_rx(QMI_CLIENT_DPM, src_node, src_port, data, bytes);
}
#endif

/** Reset internal IPA/GSI dataplane software state (used on reset and in host tests). */
void fg_cell_ipa_reset_state(void)
{
    memset(&s_ipa, 0, sizeof(s_ipa));
    memset(&s_dpm_wda, 0, sizeof(s_dpm_wda));
    s_ipa.qmi_txn = 1u;
    s_ipa.last_pub_state = 0xffu;
    s_ipa.last_pub_flags = 0xffu;
}

/** Initialize IPA/GSI rings and optionally program SM6225 MMIO if clock is active and !modem_resetting. */
int fg_cell_ipa_init(const struct FgIpaConfig *cfg)
{
    uint32_t saved_loader_diag = 0u;
    if (!cfg || !cfg->dma_virt || cfg->dma_size < FG_IPA_DMA_MIN_BYTES) return -1;

    if (cfg->handoff_va) {
        const volatile struct FgIpaHandoff *ih =
            (const volatile struct FgIpaHandoff *)(cfg->handoff_va + FG_IPA_HANDOFF_OFFSET);
        saved_loader_diag = ih->loader_diag;
    }

    fg_cell_ipa_reset_state();
    s_ipa.cfg = *cfg;
    s_ipa.handoff_va = cfg->handoff_va;
    s_ipa.loader_diag = saved_loader_diag;
    if (s_ipa.cfg.mux_id == 0u) s_ipa.cfg.mux_id = QMAP_DEFAULT_MUX_ID;
    if (s_ipa.cfg.ep_type == 0u) s_ipa.cfg.ep_type = QMI_DATA_EP_EMBEDDED;
    if (s_ipa.cfg.ep_iface_id == 0u) s_ipa.cfg.ep_iface_id = 1u;

    ipa_dma_zero_dev((volatile uint8_t *)s_ipa.cfg.dma_virt, DMA_OFF_END);
    s_ipa.stats.initialized = 1u;
    s_ipa.stats.clock_active = cfg->clock_active;
    s_ipa.stats.modem_resetting = cfg->modem_resetting;

#ifdef FOGONA_RADIO
    if (cfg->register_qrtr) {
        s_ipa.send_fn = fg_qrtr_send;
        s_ipa.lookup_fn = fg_qrtr_service_lookup;
        if (fg_qrtr_register_client(QMI_CLIENT_WDA, qrtr_rx_wda)) s_ipa.stats.wda_qmi_bound = 1u;
        if (fg_qrtr_register_client(QMI_CLIENT_IPA, qrtr_rx_ipa)) s_ipa.stats.ipa_qmi_bound = 1u;
        (void)fg_qrtr_register_client(QMI_CLIENT_DPM, qrtr_rx_dpm);
    }
#endif

    if (s_ipa.stats.clock_active && !s_ipa.stats.modem_resetting) {
        ipa_program_hardware();
        ipa_notify_smp2p_clock(1);
    }
    refresh_dataplane_ready();
    publish_handoff_to(s_ipa.handoff_va);
    return 0;
}

/** Convenience runtime init wiring Fogona MMIO/DMA windows from wlan/memory.h. */
int fg_cell_ipa_init_default(uintptr_t handoff_va)
{
    struct FgIpaConfig cfg;
    (void)handoff_va;
#ifdef FOGONA_RADIO
    memset(&cfg, 0, sizeof(cfg));
    cfg.ipa_mmio = (uintptr_t)FG_IPA_BASE_PA;
    cfg.gsi_mmio = (uintptr_t)FG_IPA_GSI_PA;
    cfg.dma_virt = (uintptr_t)FG_IPA_DMA_PA;
    cfg.dma_iova = (uint64_t)FG_IPA_IOVA;
    cfg.dma_size = FG_IPA_DMA_BYTES;
    cfg.mux_id = QMAP_DEFAULT_MUX_ID;
    cfg.clock_active = 0u;
    cfg.modem_resetting = 0u;
    cfg.register_qrtr = 1u;
    cfg.ep_type = QMI_DATA_EP_EMBEDDED;
    cfg.ep_iface_id = 1u;
    cfg.handoff_va = handoff_va ? handoff_va : (uintptr_t)FG_WLAN_HANDOFF;
    return fg_cell_ipa_init(&cfg);
#else
    (void)cfg;
    return -1;
#endif
}

int fg_cell_ipa_initialized(void)
{
    return s_ipa.stats.initialized ? 1 : 0;
}

/** Bind explicit QMI send/lookup transport callbacks (used by unit tests and custom harnesses). */
void fg_cell_ipa_bind_qmi(FgQmiSendFn send_fn, FgQmiLookupFn lookup_fn)
{
    s_ipa.send_fn = send_fn;
    s_ipa.lookup_fn = lookup_fn;
    s_ipa.stats.wda_qmi_bound = (uint8_t)(send_fn != NULL);
    s_ipa.stats.ipa_qmi_bound = (uint8_t)(send_fn != NULL);
}

/** Update IPA clock gate state; runs deferred hardware programming when active and !modem_resetting. */
void fg_cell_ipa_set_clock_active(int active)
{
    s_ipa.stats.clock_active = (uint8_t)(active != 0);
    if (s_ipa.stats.clock_active && !modem_fatal_latched() && !s_ipa.hw_configured)
        ipa_program_hardware();
    if (!s_ipa.stats.clock_active || !modem_fatal_latched())
        ipa_notify_smp2p_clock(s_ipa.stats.clock_active);
    ipa_ring_primed_rx_doorbells_once();
    refresh_dataplane_ready();
    publish_handoff_to(s_ipa.handoff_va);
}

/** Latch modem_resetting immediately to block all IPA/GSI MMIO and ring traffic during SSR. */
void fg_cell_set_modem_resetting(int resetting)
{
    if (resetting) {
        latch_modem_resetting();
        ipa_notify_smp2p_clock(0);
    } else {
        s_ipa.stats.modem_resetting = 0u;
        if (s_ipa.stats.clock_active && s_ipa.stats.initialized &&
            !s_ipa.hw_configured && !modem_fatal_latched()) {
            ipa_program_hardware();
        }
    }
    ipa_dmb();
    ipa_ring_primed_rx_doorbells_once();
    refresh_dataplane_ready();
    publish_handoff_to(s_ipa.handoff_va);
}

int fg_ipa_can_dma(void)
{
    return bus_access_allowed();
}

/** Record QRTR server appearance/disappearance for QMI_WDA (0x1a), QMI_DPM (0x2f), and QMI_IPA (0x31 / 0x30). */
void fg_cell_ipa_on_service(unsigned service, unsigned instance,
                            unsigned node, unsigned port, int alive)
{
    (void)instance;
    if (qmi_is_ipa_service(service)) {
        if (alive) {
            /* Prefer canonical QMI_IPA (0x31) if both 0x30 and 0x31 advertise. */
            if (!s_ipa.ipa_node_valid || service == QMI_SVC_IPA_V01) {
                s_ipa.stats.ipa_svc_id = (uint16_t)service;
                s_ipa.stats.ipa_node = node;
                s_ipa.stats.ipa_port = port;
                s_ipa.ipa_node_valid = 1u;
            }
        } else if (s_ipa.stats.ipa_svc_id == service) {
            s_ipa.ipa_node_valid = 0u;
            s_ipa.stats.modem_init_done = 0u;
            s_ipa.stats.init_driver_sent = 0u;
        }
    } else if (service == QMI_SVC_WDA) {
        if (alive) {
            s_ipa.stats.wda_node = node;
            s_ipa.stats.wda_port = port;
            s_ipa.wda_node_valid = 1u;
        } else {
            s_ipa.wda_node_valid = 0u;
            s_ipa.stats.wda_configured = 0u;
            s_ipa.stats.wda_sent = 0u;
            s_ipa.wda_attempt = 0u;
            s_ipa.cfg.ep_type = QMI_DATA_EP_EMBEDDED;
            s_ipa.cfg.ep_iface_id = 1u;
            s_dpm_wda.wda_exhausted = 0u;
            s_dpm_wda.wda_get_sent = 0u;
            s_dpm_wda.wda_get_tried = 0u;
            s_dpm_wda.wda_cooldown = 0u;
            s_dpm_wda.wda_rounds = 0u;
        }
    } else if (service == QMI_SVC_DPM) {
        if (alive) {
            s_dpm_wda.dpm_node = node;
            s_dpm_wda.dpm_port = port;
            if (!s_dpm_wda.dpm_node_valid) {
                s_dpm_wda.dpm_node_valid = 1u;
                fg_ipa_trace("ipa: dpm svc up", port);
                /* If WDA exhausted before DPM arrived, immediately schedule a fresh WDA round. */
                if (s_dpm_wda.wda_exhausted && !s_ipa.stats.wda_configured) {
                    s_dpm_wda.wda_exhausted = 0u;
                    s_dpm_wda.wda_cooldown = 0u;
                    s_dpm_wda.wda_get_tried = 0u;
                    s_ipa.wda_attempt = 0u;
                    s_ipa.cfg.ep_type = QMI_DATA_EP_EMBEDDED;
                    s_ipa.cfg.ep_iface_id = 1u;
                    s_ipa.stats.wda_sent = 0u;
                }
            }
        } else {
            s_dpm_wda.dpm_node_valid = 0u;
            s_dpm_wda.dpm_sent = 0u;
            s_dpm_wda.dpm_done = 0u;
            s_dpm_wda.dpm_ok = 0u;
            s_dpm_wda.dpm_wait_ticks = 0u;
        }
    }
    ipa_ring_primed_rx_doorbells_once();
    refresh_dataplane_ready();
    if (s_ipa.stats.clock_active && !modem_fatal_latched())
        publish_handoff_to(s_ipa.handoff_va);
}

static void advance_wda_ep_fallback(void)
{
    static const uint32_t k_wda_ep_types[5] = {
        QMI_DATA_EP_EMBEDDED, QMI_DATA_EP_EMBEDDED,
        QMI_DATA_EP_BAM_DMUX, QMI_DATA_EP_BAM_DMUX, 0u
    };
    static const uint32_t k_wda_ep_ifaces[5] = { 1u, 0u, 1u, 0u, 0u };
    uint8_t next = (uint8_t)(s_ipa.wda_attempt + 1u);

    while (next < 5u &&
           k_wda_ep_types[next] == s_ipa.cfg.ep_type &&
           k_wda_ep_ifaces[next] == s_ipa.cfg.ep_iface_id) {
        next++;
    }
    if (next >= 5u) {
        s_dpm_wda.wda_exhausted = 1u;
        s_dpm_wda.wda_cooldown = 0u;
        return;
    }

    s_ipa.wda_attempt = next;
    s_ipa.cfg.ep_type = k_wda_ep_types[next];
    s_ipa.cfg.ep_iface_id = k_wda_ep_ifaces[next];
    s_ipa.stats.wda_sent = 0u;
}

static void record_wda_negotiated(const struct QmiWdaDataFormat *fmt)
{
    if (!fmt) return;
    s_ipa.stats.wda_rsp_qos_format = fmt->has_qos ? fmt->qos_format : 0u;
    s_ipa.stats.wda_rsp_has_dl_min_padding = fmt->has_dl_min_padding;
    s_ipa.stats.wda_rsp_has_flow_control = fmt->has_flow_control;
    s_ipa.stats.wda_rsp_flow_control = fmt->flow_control;
    s_ipa.stats.wda_dl_max_datagrams = fmt->dl_max_datagrams;
    s_ipa.stats.wda_dl_max_size = fmt->dl_max_size;
    s_ipa.stats.wda_ul_max_datagrams = fmt->ul_max_datagrams;
    s_ipa.stats.wda_ul_max_size = fmt->ul_max_size;
    s_ipa.stats.wda_dl_min_padding = fmt->dl_min_padding;
    s_ipa.post_wda_rb_pending = 1u;
}

static void maybe_sample_post_wda_readback(void)
{
    char msg[48];
    unsigned p;
    uint64_t detail;

    if (!s_ipa.stats.wda_configured || !s_ipa.post_wda_rb_pending) return;
    if (!bus_access_allowed()) return;

    s_ipa.stats.rb_counter_cfg = ipa_reg_read32(IPA_REG_COUNTER_CFG);
    s_ipa.stats.rb_tx_cfg = ipa_reg_read32(IPA_REG_TX_CFG);
    s_ipa.stats.rb_state_aggr_active = ipa_reg_read32(IPA_REG_STATE_AGGR_ACTIVE);
    s_ipa.stats.rb_ep9_aggr = ipa_ep_read(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_AGGR);
    s_ipa.stats.rb_ep9_hdr = ipa_ep_read(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HDR);
    s_ipa.stats.rb_ep9_hdr_ext = ipa_ep_read(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_HDR_EXT);
    s_ipa.stats.rb_ep9_cfg = ipa_ep_read(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_INIT_CFG);
    s_ipa.stats.rb_ep9_status = ipa_ep_read(FG_IPA_EP_AP_MODEM_RX, IPA_REG_ENDP_STATUS);
    s_ipa.stats.rb_ep1_aggr = ipa_ep_read(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_AGGR);
    s_ipa.stats.rb_ep1_hdr = ipa_ep_read(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HDR);
    s_ipa.stats.rb_ep1_hdr_ext = ipa_ep_read(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_HDR_EXT);
    s_ipa.stats.rb_ep1_cfg = ipa_ep_read(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_INIT_CFG);
    s_ipa.stats.rb_ep1_status = ipa_ep_read(FG_IPA_EP_AP_MODEM_TX, IPA_REG_ENDP_STATUS);
    s_ipa.stats.reg_readback_valid = 1u;
    s_ipa.post_wda_rb_pending = 0u;

    /* Only emit pre-traffic so live `ipa: c=...` latency logs are never overwritten. */
    if (s_ipa.stats.tx_packets != 0u || s_ipa.lat_log_cnt != 0u || s_ipa.post_wda_rb_logged)
        return;
    s_ipa.post_wda_rb_logged = 1u;

    p = 0u;
    ipa_append_str(msg, &p, sizeof(msg), "ipa: ep1 h=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep1_hdr, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " e=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep1_hdr_ext, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " s=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep1_status, 8u);
    msg[p] = 0;
    detail = ((uint64_t)s_ipa.stats.rb_tx_cfg << 32) | s_ipa.stats.rb_ep1_cfg;
    fg_ipa_trace(msg, (unsigned long)detail);

    p = 0u;
    ipa_append_str(msg, &p, sizeof(msg), "ipa: ep9 h=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep9_hdr, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " e=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep9_hdr_ext, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " s=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep9_status, 8u);
    msg[p] = 0;
    detail = ((uint64_t)s_ipa.stats.rb_ep9_cfg << 32) | s_ipa.stats.rb_ep9_aggr;
    fg_ipa_trace(msg, (unsigned long)detail);

    p = 0u;
    ipa_append_str(msg, &p, sizeof(msg), "ipa: wda d=");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.wda_dl_max_datagrams);
    ipa_append_str(msg, &p, sizeof(msg), "/");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.wda_dl_max_size);
    ipa_append_str(msg, &p, sizeof(msg), " u=");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.wda_ul_max_datagrams);
    ipa_append_str(msg, &p, sizeof(msg), "/");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.wda_ul_max_size);
    ipa_append_str(msg, &p, sizeof(msg), " p=");
    ipa_append_u32(msg, &p, sizeof(msg), s_ipa.stats.wda_dl_min_padding);
    msg[p] = 0;
    detail = ((uint64_t)s_ipa.stats.wda_dl_min_padding << 32) |
             ((uint64_t)s_ipa.stats.wda_rsp_flow_control << 24) |
             ((uint64_t)s_ipa.stats.wda_rsp_has_dl_min_padding << 16) |
             (s_ipa.stats.wda_dl_max_size & 0xffffu);
    fg_ipa_trace(msg, (unsigned long)detail);

    p = 0u;
    ipa_append_str(msg, &p, sizeof(msg), "ipa: rb 9=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep9_aggr, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " 1=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_ep1_aggr, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " a=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_state_aggr_active, 8u);
    ipa_append_str(msg, &p, sizeof(msg), " c=");
    ipa_append_hex(msg, &p, sizeof(msg), s_ipa.stats.rb_counter_cfg, 3u);
    msg[p] = 0;
    detail = ((uint64_t)s_ipa.stats.rb_ep9_aggr << 32) |
             ((uint64_t)(s_ipa.stats.rb_counter_cfg & 0xffffu) << 16) |
             (s_ipa.stats.rb_tx_cfg & 0xffffu);
    fg_ipa_trace(msg, (unsigned long)detail);
}

static void record_ipa_config_req(const struct QmiIpaConfigReq *creq)
{
    char msg[48];
    unsigned p = 0u;
    uint64_t detail;

    if (!creq) return;
    s_ipa.stats.ipa_cfg_received = 1u;
    s_ipa.stats.ipa_cfg_hw_deaggr = creq->hw_deaggr_supported;
    s_ipa.stats.ipa_cfg_peripheral_type = creq->peripheral_type;
    s_ipa.stats.ipa_cfg_ingress_pipe_mode = creq->ingress_pipe_mode;
    s_ipa.stats.ipa_cfg_max_aggr_frame_size = creq->max_aggr_frame_size;
    s_ipa.stats.ipa_cfg_dl_aggr_time_ms = creq->dl_aggr_time_limit;
    s_ipa.stats.ipa_cfg_dl_aggr_pkt_limit = creq->dl_aggr_pkt_limit;
    s_ipa.stats.ipa_cfg_dl_aggr_byte_limit = creq->dl_aggr_byte_limit;
    s_ipa.stats.ipa_cfg_ul_fifo_size = creq->ul_fifo_size;
    s_ipa.stats.ipa_cfg_dl_fifo_size = creq->dl_fifo_size;
    s_ipa.stats.ipa_cfg_dl_buf_size = creq->dl_buf_size;

    if (s_ipa.stats.tx_packets != 0u || s_ipa.lat_log_cnt != 0u)
        return;

    ipa_append_str(msg, &p, sizeof(msg), "ipa: cfg t=");
    ipa_append_u32(msg, &p, sizeof(msg), (uint32_t)creq->peripheral_type);
    ipa_append_str(msg, &p, sizeof(msg), "/");
    ipa_append_u32(msg, &p, sizeof(msg), (uint32_t)creq->ingress_pipe_mode);
    ipa_append_str(msg, &p, sizeof(msg), " dt=");
    ipa_append_u32(msg, &p, sizeof(msg), creq->dl_aggr_time_limit);
    ipa_append_str(msg, &p, sizeof(msg), " sz=");
    ipa_append_u32(msg, &p, sizeof(msg), creq->max_aggr_frame_size);
    ipa_append_str(msg, &p, sizeof(msg), " db=");
    ipa_append_u32(msg, &p, sizeof(msg), creq->dl_buf_size);
    msg[p] = 0;
    detail = ((uint64_t)creq->dl_fifo_size << 32) |
             ((uint64_t)(creq->dl_buf_size & 0xffffu) << 16) |
             (creq->ul_fifo_size & 0xffffu);
    fg_ipa_trace(msg, (unsigned long)detail);
}

static void maybe_send_init_complete_ind(void)
{
    /* Match stock ipam.ko (ipa3_q6_clnt_svc_arrive / ipa3_handle_indication_req):
     * send QMI_IPA_INIT_COMPLETE_IND (0x0022) only after BOTH QMI_IPA_INIT_DRIVER
     * succeeds AND MPSS has registered via QMI_IPA_INDICATION_REGISTER (0x0020),
     * addressed to MPSS's client peer (ind_peer_node, ind_peer_port).
     * Do NOT send QMI_IPA_ENDP_DESC_IND (0x003f) for embedded SM6225 WWAN; MPSS's
     * ipa_qmi_client_ind_cb() asserts on msg_id != QMI_IPA_INIT_COMPLETE_IND. */
    if (!s_ipa.stats.init_driver_ok || !s_ipa.ind_peer_valid || s_ipa.stats.init_complete_sent)
        return;
    unsigned n = qmi_ipa_build_init_complete_ind(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                 ++s_ipa.qmi_txn, 0u, 0u);
    s_ipa.stats.init_complete_sent = 1u;
    if (!send_qmi_buf(QMI_CLIENT_IPA, s_ipa.ind_peer_node, s_ipa.ind_peer_port, n))
        s_ipa.stats.init_complete_sent = 0u;
}

/** Handle incoming QMI_WDA and QMI_IPA messages delivered over QRTR. */
void fg_cell_ipa_on_qmi_rx(unsigned dst_port, unsigned src_node, unsigned src_port,
                           const uint8_t *data, unsigned bytes)
{
    uint8_t cntl = 0u;
    uint16_t txn = 0u, msg_id = 0u, tlv_len = 0u, err = 0u;

    if (!data || !qmi_msg_parse_header(data, bytes, &cntl, &txn, &msg_id, &tlv_len)) return;

    if (dst_port == QMI_CLIENT_DPM) {
        if (msg_id == QMI_DPM_OPEN_PORT && cntl == QMI_CNTL_RESPONSE) {
            int rc = qmi_dpm_parse_open_port_rsp(data, bytes, &err);
            s_dpm_wda.dpm_done = 1u;
            if (rc == 0) {
                s_dpm_wda.dpm_ok = 1u;
                s_dpm_wda.last_dpm_err = 0u;
                fg_ipa_trace("ipa: dpm open ok", (unsigned long)src_port);
            } else {
                s_dpm_wda.dpm_ok = 0u;
                s_dpm_wda.last_dpm_err = (err != 0u) ? err : 0xffffu;
                fg_ipa_trace("ipa: dpm open err", s_dpm_wda.last_dpm_err);
            }
        }
        refresh_dataplane_ready();
        return;
    }

    if (dst_port == QMI_CLIENT_WDA) {
        if (msg_id == QMI_WDA_SET_DATA_FORMAT && cntl == QMI_CNTL_RESPONSE) {
            struct QmiWdaDataFormat fmt;
            int rc = qmi_wda_parse_data_format_rsp(data, bytes, &fmt, &err);
            if (rc == 0) {
                if (fmt.link_protocol == QMI_WDA_LINK_RAW_IP &&
                    fmt.ul_agg_protocol == QMI_WDA_AGG_QMAP &&
                    fmt.dl_agg_protocol == QMI_WDA_AGG_QMAP) {
                    s_ipa.stats.wda_configured = 1u;
                    s_dpm_wda.wda_exhausted = 0u;
                    s_dpm_wda.wda_cooldown = 0u;
                    record_wda_negotiated(&fmt);
                    maybe_sample_post_wda_readback();
                } else {
                    s_ipa.stats.last_wda_err = 0xfffeu;
                    advance_wda_ep_fallback();
                }
            } else {
                s_ipa.stats.last_wda_err = (err != 0u) ? err : 0xffffu;
                fg_ipa_trace("ipa: wda set err", s_ipa.stats.last_wda_err);
                advance_wda_ep_fallback();
            }
        } else if (msg_id == QMI_WDA_GET_DATA_FORMAT && cntl == QMI_CNTL_RESPONSE) {
            struct QmiWdaDataFormat fmt;
            int rc = qmi_wda_parse_data_format_rsp(data, bytes, &fmt, &err);
            s_dpm_wda.wda_get_sent = 0u;
            if (rc == 0 &&
                fmt.link_protocol == QMI_WDA_LINK_RAW_IP &&
                fmt.ul_agg_protocol == QMI_WDA_AGG_QMAP &&
                fmt.dl_agg_protocol == QMI_WDA_AGG_QMAP) {
                s_ipa.stats.wda_configured = 1u;
                s_dpm_wda.wda_exhausted = 0u;
                s_dpm_wda.wda_cooldown = 0u;
                fg_ipa_trace("ipa: wda get ok", fmt.dl_max_size);
                record_wda_negotiated(&fmt);
                maybe_sample_post_wda_readback();
            } else if (rc < 0) {
                fg_ipa_trace("ipa: wda get err", (unsigned long)((err != 0u) ? err : 0xffffu));
            }
        }
        refresh_dataplane_ready();
        return;
    }

    if (dst_port != QMI_CLIENT_IPA) return;
    s_ipa.ipa_rx_count++;

    if (msg_id == QMI_IPA_INIT_DRIVER && cntl == QMI_CNTL_RESPONSE) {
        struct QmiIpaInitDriverRsp rsp;
        int rc = qmi_ipa_parse_init_driver_rsp(data, bytes, &rsp, &err);
        if (rc == 0) {
            s_ipa.stats.init_driver_ok = 1u;
            if (!rsp.modem_init_pending) s_ipa.stats.modem_init_done = 1u;
            maybe_send_init_complete_ind();
        } else {
            s_ipa.stats.last_ipa_qmi_err = (err != 0u) ? err : 0xffffu;
        }
    } else if (msg_id == QMI_IPA_INDICATION_REGISTER && cntl == QMI_CNTL_REQUEST) {
        struct QmiIpaIndicationRegReq ireq;
        s_ipa.ind_reg_rx = 1u;
        if (qmi_ipa_parse_indication_register_req(data, bytes, &ireq) == 0) {
            s_ipa.ind_peer_node = src_node;
            s_ipa.ind_peer_port = src_port;
            s_ipa.ind_peer_valid = 1u;
            unsigned n = qmi_ipa_build_result_rsp(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                  txn, QMI_IPA_INDICATION_REGISTER, 0u, 0u);
            (void)send_qmi_buf(QMI_CLIENT_IPA, src_node, src_port, n);
            maybe_send_init_complete_ind();
        }
    } else if (msg_id == QMI_IPA_INSTALL_FILTER_RULE && cntl == QMI_CNTL_REQUEST) {
        struct QmiIpaInstallFilterReq *freq = &s_ipa.last_filter_req;
        s_ipa.filter_rx = 1u;
        if (qmi_ipa_parse_install_filter_req(data, bytes, freq) == 0) {
            struct QmiIpaInstallFilterRsp *frsp = &s_ipa.last_filter_rsp;
            struct QmiIpaFilterInstalledNotifReq *fnotif = &s_ipa.last_filter_notif;
            unsigned base_handle = s_ipa.stats.filter_rules_installed;
            unsigned n, notif_node, notif_port;
            memset(frsp, 0, sizeof(*frsp));
            frsp->handle_count = freq->rule_count;
            for (unsigned i = 0u; i < freq->rule_count; i++) {
                uint32_t handle = (uint32_t)(base_handle + i + 1u);
                frsp->filter_spec_ids[i] = freq->rules[i].filter_spec_id;
                frsp->filter_handles[i] = handle;
                if (freq->rules[i].is_rule_id_valid && frsp->rule_id_count < QMI_IPA_FILTER_MAX_RULES)
                    frsp->rule_ids[frsp->rule_id_count++] = freq->rules[i].rule_id;
            }
            ipa_commit_tx_flt_rules(freq, frsp);
            s_ipa.stats.filter_rules_installed += freq->rule_count;
            n = qmi_ipa_build_install_filter_rsp(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                 txn, 0u, 0u, frsp);
            (void)send_qmi_buf(QMI_CLIENT_IPA, src_node, src_port, n);

            memset(fnotif, 0, sizeof(*fnotif));
            fnotif->source_pipe_index = freq->has_source_pipe_index ?
                                        freq->source_pipe_index : FG_IPA_EP_AP_MODEM_TX;
            fnotif->install_status = 0u;
            fnotif->handle_count = frsp->handle_count;
            for (unsigned i = 0u; i < frsp->handle_count; i++) {
                fnotif->filter_spec_ids[i] = frsp->filter_spec_ids[i];
                fnotif->filter_handles[i] = frsp->filter_handles[i];
            }
            fnotif->rule_id_count = frsp->rule_id_count;
            for (unsigned i = 0u; i < frsp->rule_id_count; i++)
                fnotif->rule_ids[i] = frsp->rule_ids[i];
            notif_node = s_ipa.ipa_node_valid ? s_ipa.stats.ipa_node : src_node;
            notif_port = s_ipa.ipa_node_valid ? s_ipa.stats.ipa_port : src_port;
            n = qmi_ipa_build_filter_installed_notif_req(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                         ++s_ipa.qmi_txn, fnotif);
            if (send_qmi_buf(QMI_CLIENT_IPA, notif_node, notif_port, n))
                s_ipa.stats.filter_notif_sent = 1u;
        }
    } else if (msg_id == QMI_IPA_FILTER_INSTALLED_NOTIF && cntl == QMI_CNTL_RESPONSE) {
        (void)qmi_parse_result_tlv(data, bytes, &err, &err);
    } else if (msg_id == QMI_IPA_CONFIG && cntl == QMI_CNTL_REQUEST) {
        struct QmiIpaConfigReq creq;
        s_ipa.config_rx = 1u;
        if (qmi_ipa_parse_config_req(data, bytes, &creq) == 0) {
            unsigned n = qmi_ipa_build_result_rsp(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                  txn, QMI_IPA_CONFIG, 0u, 0u);
            record_ipa_config_req(&creq);
            (void)send_qmi_buf(QMI_CLIENT_IPA, src_node, src_port, n);
        }
    } else if (msg_id == QMI_IPA_DRIVER_INIT_COMPLETE && cntl == QMI_CNTL_REQUEST) {
        uint8_t status = 1u;
        int rc = qmi_ipa_parse_driver_init_complete_req(data, bytes, &status);
        unsigned n;
        s_ipa.drv_cmplt_rx = 1u;
        s_ipa.drv_cmplt_parse_ok = (rc == 0) ? 1u : 0u;
        s_ipa.drv_cmplt_status = (rc == 0 && status != 0u) ? 1u : 0u;
        n = qmi_ipa_build_result_rsp(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                     txn, QMI_IPA_DRIVER_INIT_COMPLETE, 0u, 0u);
        if (send_qmi_buf(QMI_CLIENT_IPA, src_node, src_port, n))
            s_ipa.drv_cmplt_rsp_sent = 1u;
        /* Stock ipam.ko (ipa3_handle_modem_init_cmplt_req) unconditionally marks
         * modem init complete on 0x0035 receipt (Qualcomm status=1 means TRUE). */
        s_ipa.stats.modem_init_done = 1u;
    }
    ipa_ring_primed_rx_doorbells_once();
    refresh_dataplane_ready();
    if (s_ipa.stats.clock_active && !modem_fatal_latched())
        publish_handoff_to(s_ipa.handoff_va);
}

static void step_dpm_and_wda_retry(void)
{
    if (s_ipa.stats.modem_init_done && s_dpm_wda.dpm_node_valid && !s_dpm_wda.dpm_done) {
        if (!s_dpm_wda.dpm_sent) {
            struct QmiDpmHwPort hw;
            unsigned n;
            hw.ep_type = QMI_DATA_EP_EMBEDDED;
            hw.iface_id = 1u;
            hw.rx_id = FG_IPA_EP_AP_MODEM_TX;
            hw.tx_id = FG_IPA_EP_AP_MODEM_RX;
            n = qmi_dpm_build_open_port_req(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf), ++s_ipa.qmi_txn, &hw);
            s_dpm_wda.dpm_sent = 1u;
            s_dpm_wda.dpm_wait_ticks = 0u;
            if (!send_qmi_buf(QMI_CLIENT_DPM, s_dpm_wda.dpm_node, s_dpm_wda.dpm_port, n))
                s_dpm_wda.dpm_sent = 0u;
        } else if (++s_dpm_wda.dpm_wait_ticks >= DPM_WAIT_TIMEOUT_POLLS) {
            s_dpm_wda.dpm_done = 1u;
            fg_ipa_trace("ipa: dpm tmo", s_dpm_wda.dpm_wait_ticks);
        }
    }

    if (s_ipa.stats.modem_init_done && s_ipa.wda_node_valid &&
        !s_ipa.stats.wda_configured && s_dpm_wda.wda_exhausted) {
        if (!s_dpm_wda.wda_get_tried && !s_dpm_wda.wda_get_sent) {
            unsigned n = qmi_wda_build_get_data_format(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf),
                                                       ++s_ipa.qmi_txn, 1u,
                                                       QMI_DATA_EP_EMBEDDED, 1u);
            s_dpm_wda.wda_get_tried = 1u;
            s_dpm_wda.wda_get_sent = 1u;
            if (!send_qmi_buf(QMI_CLIENT_WDA, s_ipa.stats.wda_node, s_ipa.stats.wda_port, n))
                s_dpm_wda.wda_get_sent = 0u;
        } else if (s_dpm_wda.wda_rounds < WDA_MAX_RETRY_ROUNDS &&
                   ++s_dpm_wda.wda_cooldown >= WDA_RETRY_COOLDOWN_POLLS) {
            s_dpm_wda.wda_rounds++;
            s_dpm_wda.wda_exhausted = 0u;
            s_dpm_wda.wda_cooldown = 0u;
            s_dpm_wda.wda_get_tried = 0u;
            s_dpm_wda.wda_get_sent = 0u;
            s_ipa.wda_attempt = 0u;
            s_ipa.cfg.ep_type = QMI_DATA_EP_EMBEDDED;
            s_ipa.cfg.ep_iface_id = 1u;
            s_ipa.stats.wda_sent = 0u;
            if (s_dpm_wda.dpm_node_valid && !s_dpm_wda.dpm_ok) {
                s_dpm_wda.dpm_sent = 0u;
                s_dpm_wda.dpm_done = 0u;
                s_dpm_wda.dpm_wait_ticks = 0u;
            }
            fg_ipa_trace("ipa: wda retry", s_dpm_wda.wda_rounds);
        }
    }
}

static void step_qmi_handshake(void)
{
    if (!s_ipa.send_fn || s_ipa.stats.modem_resetting || !s_ipa.stats.clock_active) return;

    if (s_ipa.lookup_fn) {
        unsigned node = 0u, port = 0u, inst = 0u;
        if (!s_ipa.wda_node_valid && s_ipa.lookup_fn(QMI_SVC_WDA, &node, &port, &inst))
            fg_cell_ipa_on_service(QMI_SVC_WDA, inst, node, port, 1);
        if (!s_ipa.ipa_node_valid) {
            if (s_ipa.lookup_fn(QMI_SVC_IPA_V01, &node, &port, &inst))
                fg_cell_ipa_on_service(QMI_SVC_IPA_V01, inst, node, port, 1);
        }
        if (!s_dpm_wda.dpm_node_valid && s_ipa.lookup_fn(QMI_SVC_DPM, &node, &port, &inst))
            fg_cell_ipa_on_service(QMI_SVC_DPM, inst, node, port, 1);
    }

    step_dpm_and_wda_retry();

    if (s_ipa.ipa_node_valid && s_ipa.stats.sram_initialized && !s_ipa.stats.init_driver_sent) {
        struct QmiIpaInitDriverReq req;
        unsigned n;
        uint32_t baddr = s_ipa.stats.sram_baddr;
        memset(&req, 0, sizeof(req));
        req.has_platform_type = 1u;
        req.platform_type = QMI_IPA_PLATFORM_MSM_ANDROID;
        req.has_hdr_tbl = 1u;
        req.hdr_tbl.start = baddr + FG_IPA_MEM_MODEM_HDR_OFF;
        req.hdr_tbl.end = baddr + FG_IPA_MEM_MODEM_HDR_OFF + FG_IPA_MEM_MODEM_HDR_SIZE - 1u;
        req.has_v4_route_tbl = 1u;
        req.v4_route_tbl.start = baddr + FG_IPA_MEM_V4_RT_OFF;
        req.v4_route_tbl.end = 7u;
        req.has_v6_route_tbl = 1u;
        req.v6_route_tbl.start = baddr + FG_IPA_MEM_V6_RT_OFF;
        req.v6_route_tbl.end = 7u;
        req.has_v4_filter_start = 1u;
        req.v4_filter_start = baddr + FG_IPA_MEM_V4_FLT_OFF;
        req.has_v6_filter_start = 1u;
        req.v6_filter_start = baddr + FG_IPA_MEM_V6_FLT_OFF;
        req.has_modem_mem = 1u;
        req.modem_mem.start = baddr + FG_IPA_MEM_MODEM_OFF;
        req.modem_mem.size = FG_IPA_MEM_MODEM_SIZE;
        req.has_ctrl_comm_dest_ep = 1u;
        req.ctrl_comm_dest_ep = FG_IPA_EP_AP_MODEM_RX;
        req.has_is_ssr_bootup = 1u;
        req.is_ssr_bootup = 0u;
        req.has_hdr_proc_ctx_tbl = 1u;
        req.hdr_proc_ctx_tbl.start = baddr + FG_IPA_MEM_MODEM_PROC_OFF;
        req.hdr_proc_ctx_tbl.end = baddr + FG_IPA_MEM_MODEM_PROC_OFF + FG_IPA_MEM_MODEM_PROC_SIZE - 1u;
        req.has_stats_quota = 1u;
        req.stats_quota.start = baddr + FG_IPA_MEM_STATS_QUOTA_OFF;
        req.stats_quota.size = FG_IPA_MEM_STATS_QUOTA_SIZE;
        req.has_smem_info = 1u;
        req.smem_info.start = baddr;
        req.smem_info.size = s_ipa.stats.sram_size ? s_ipa.stats.sram_size : FG_IPA_SRAM_BYTES;

        n = qmi_ipa_build_init_driver_req(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf), ++s_ipa.qmi_txn, &req);
        s_ipa.stats.init_driver_sent = 1u;
        if (!send_qmi_buf(QMI_CLIENT_IPA, s_ipa.stats.ipa_node, s_ipa.stats.ipa_port, n))
            s_ipa.stats.init_driver_sent = 0u;
    }

    maybe_send_init_complete_ind();

    /* On SM6225 MPSS, QMI_WDA_SET_DATA_FORMAT rejects requests with 0x46 (INVALID_OPERATION)
     * before QMI_IPA_INIT_DRIVER completes (`modem_init_done == 1`). */
    if ((!s_dpm_wda.dpm_node_valid || s_dpm_wda.dpm_done) &&
        s_ipa.stats.modem_init_done && s_ipa.wda_node_valid &&
        !s_ipa.stats.wda_configured && !s_ipa.stats.wda_sent &&
        !s_dpm_wda.wda_get_sent) {
        struct QmiWdaDataFormat cfg;
        unsigned n;
        memset(&cfg, 0, sizeof(cfg));
        cfg.has_qos = 1u;
        cfg.qos_format = 0u;
        cfg.link_protocol = QMI_WDA_LINK_RAW_IP;
        cfg.ul_agg_protocol = QMI_WDA_AGG_QMAP;
        cfg.dl_agg_protocol = QMI_WDA_AGG_QMAP;
        cfg.dl_max_datagrams = QMAP_DL_AGGR_LIMIT;
        cfg.dl_max_size = FG_IPA_BUF_STRIDE;
        cfg.ul_max_datagrams = QMAP_AGGR_LIMIT;
        cfg.ul_max_size = FG_IPA_BUF_STRIDE;
        cfg.has_ep_info = (s_ipa.cfg.ep_type != 0u) ? 1u : 0u;
        cfg.ep_type = s_ipa.cfg.ep_type;
        cfg.ep_iface_id = s_ipa.cfg.ep_iface_id;

        n = qmi_wda_build_set_data_format(s_ipa.qmi_buf, sizeof(s_ipa.qmi_buf), ++s_ipa.qmi_txn, &cfg);
        s_ipa.stats.wda_sent = 1u;
        if (!send_qmi_buf(QMI_CLIENT_WDA, s_ipa.stats.wda_node, s_ipa.stats.wda_port, n))
            s_ipa.stats.wda_sent = 0u;
    }
}

/** Service IPA/GSI event rings and QMI_WDA / QMI_IPA handshake when !modem_resetting. */
void fg_cell_ipa_poll(void)
{
    if (!s_ipa.stats.initialized || modem_fatal_latched()) {
        if (s_ipa.stats.initialized && !s_ipa.stats.modem_resetting) {
            latch_modem_resetting();
            ipa_notify_smp2p_clock(0);
            publish_handoff_to(s_ipa.handoff_va);
        }
        return;
    }

    if (s_ipa.stats.dataplane_ready) {
        uint64_t now_ticks = ipa_now_ticks();
        if (s_ipa.poll_ts_armed) {
            uint64_t gap = (now_ticks >= s_ipa.last_poll_ticks)
                               ? (now_ticks - s_ipa.last_poll_ticks)
                               : 0ull;
            if (gap > s_ipa.max_poll_gap_ticks) {
                s_ipa.max_poll_gap_ticks = gap;
                s_ipa.stats.max_poll_gap_us = ipa_ticks_to_us(gap, &s_ipa.cntfrq);
            }
        }
        s_ipa.last_poll_ticks = now_ticks;
        s_ipa.poll_ts_armed = 1u;
    } else {
        s_ipa.poll_ts_armed = 0u;
    }

    if (s_ipa.stats.clock_active) {
        if (!s_ipa.hw_configured) ipa_program_hardware();
        step_qmi_handshake();
        if (s_ipa.post_wda_rb_pending) maybe_sample_post_wda_readback();
        ipa_ring_primed_rx_doorbells_once();
        if (s_ipa.tx_db_pending) ipa_flush_tx_doorbell();
        poll_channel_events(FG_IPA_CH_AP_MODEM_TX);
        poll_channel_events(FG_IPA_CH_AP_CMD_TX);
        poll_channel_events(FG_IPA_CH_AP_LAN_RX);
        poll_channel_events(FG_IPA_CH_AP_MODEM_RX);
    }
    ipa_ring_primed_rx_doorbells_once();
    refresh_dataplane_ready();
    if (!modem_fatal_latched())
        publish_handoff_to(s_ipa.handoff_va);
}

/** Return 1 iff IPA/GSI + QMI_WDA/QMI_IPA dataplane is active and modem is not resetting. */
int fg_cell_ipa_ready(void)
{
    refresh_dataplane_ready();
    return s_ipa.stats.dataplane_ready ? 1 : 0;
}

/** Begin (begin != 0) or end/flush (begin == 0) TX doorbell batching on AP_MODEM_TX. */
void fg_cell_ipa_tx_batch(int begin)
{
    if (begin) {
        s_ipa.tx_batch_active = 1u;
        s_ipa.tx_batch_count = 0u;
        return;
    }
    s_ipa.tx_batch_active = 0u;
    ipa_flush_tx_doorbell();
}

/** Return 1 iff AP_MODEM_TX has unretired TX descriptors in flight. */
int fg_cell_ipa_tx_pending(void)
{
    if (!s_ipa.stats.dataplane_ready) return 0;
    return (s_ipa.ch[FG_IPA_CH_AP_MODEM_TX].head != s_ipa.ch[FG_IPA_CH_AP_MODEM_TX].tail) ? 1 : 0;
}

/** Transmit a raw IPv4/IPv6 packet framed in QMAP v1 over GSI AP_MODEM_TX (ch=0). */
int fg_cell_qmap_tx(uint8_t mux_id, const uint8_t *ip_pkt, uint16_t len)
{
    uint16_t buf_slot, qlen = 0u;
    int rc;

    if ((s_ipa.stats.modem_resetting || s_ipa.hw_configured) && !bus_access_allowed()) {
        publish_handoff_to(s_ipa.handoff_va);
        return -1;
    }
    if (!fg_cell_ipa_ready()) return -1;
    if (s_ipa.stats.tx_flow_paused) return -2;
    if (tx_inflight_count() >= FG_IPA_TX_MAX_INFLIGHT) return -2;

    if (qmap_encode_raw_ip(mux_id ? mux_id : s_ipa.cfg.mux_id, ip_pkt, len, 1,
                           s_ipa.tx_stage, FG_IPA_BUF_STRIDE, &qlen) < 0) {
        return -1;
    }
#ifdef FOGONA_METER
    /* Reserve before handing a datagram to hardware, even if submission fails. */
    if (!fg_admit_ip(len, 1)) return -2;
#endif
    buf_slot = s_ipa.tx_buf_seq;
    ipa_dma_copy_to_dev(tx_slot_virt(buf_slot), s_ipa.tx_stage, qlen);
    rc = commit_tx_tre(qlen, buf_slot);
    if (rc == 0) {
        ipa_track_l3_pkt(ip_pkt, len, 1, &s_ipa.last_lat_port);
        s_ipa.stats.tx_packets++;
        s_ipa.stats.tx_since_last_rx++;
        if (!s_ipa.awaiting_rx_rsp) {
            s_ipa.awaiting_rx_rsp = 1u;
            s_ipa.pending_tx_rx_start_ticks = s_ipa.last_tx_submit_ticks;
        }
    }
    return rc;
}

/** Pop one decoded raw-IP packet from the internal RX queue after polling GSI RX events. */
int fg_cell_qmap_rx_pop(uint8_t *mux_id, uint8_t *out, uint16_t cap, uint16_t *len)
{
    struct FgIpaRxQueuedPkt *slot;
    if (!out || !len) return -1;

    fg_cell_ipa_poll();
    if (s_ipa.rx_sw_count == 0u) return 0;

    slot = &s_ipa.rx_sw_q[s_ipa.rx_sw_tail];
    if (slot->len > cap) return -2;
    if (mux_id) *mux_id = slot->mux_id;
    *len = slot->len;
    memcpy(out, slot->data, slot->len);

    s_ipa.rx_sw_tail = (uint8_t)((s_ipa.rx_sw_tail + 1u) % RX_SW_QUEUE_CAP);
    s_ipa.rx_sw_count--;
    return 1;
}

/** Register an optional RX delivery callback overriding weak cell_netif_rx_l3(). */
void fg_cell_ipa_set_rx_cb(FgCellRxL3Fn cb)
{
    s_ipa.rx_cb = cb;
}

/** Register an optional trace callback invoked alongside device fg_radio_log(). */
void fg_cell_ipa_set_trace_cb(FgIpaTraceFn cb)
{
    s_ipa.trace_cb = cb;
}

/** Copy IPA/GSI and QMI_IPA/WDA diagnostic counters. */
void fg_cell_ipa_stats(struct FgIpaStats *out)
{
    if (!out) return;
    refresh_dataplane_ready();
    *out = s_ipa.stats;
    out->dpm_seen = s_dpm_wda.dpm_node_valid;
    out->dpm_sent = s_dpm_wda.dpm_sent;
    out->dpm_ok = s_dpm_wda.dpm_ok;
    out->wda_get_sent = s_dpm_wda.wda_get_sent;
    out->wda_rounds = s_dpm_wda.wda_rounds;
    out->last_dpm_err = s_dpm_wda.last_dpm_err;
}

/** Read current active QMI_WDA endpoint type/iface pair (0,0 means omitted TLV 0x17). */
void fg_cell_ipa_get_ep_info(uint32_t *ep_type, uint32_t *ep_iface_id)
{
    if (ep_type) *ep_type = s_ipa.cfg.ep_type;
    if (ep_iface_id) *ep_iface_id = s_ipa.cfg.ep_iface_id;
}
