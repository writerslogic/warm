// Per-estimate cost of the traversal distance in hnswlib (L2Space float kernel) and FAISS IndexHNSWSQ's
// SQ8 storage (the DistanceComputer HNSW calls), driven like warm/src/main.rs: batches of 32 ids, the next
// batch's first id data-dependent on the previous batch's result, 200 trials each bracketed by a clock calibration.
// usage: kcost <hnswlib|faiss> <sift_train.f32> <sift_test.f32> <hot1|hot2|cold> <single|batch4> <own|none|all> [--icount R]
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <csignal>
#include <functional>
#include <memory>
#include <string>
#include <vector>
#include <unistd.h>
#include <xmmintrin.h>
#include "hnswlib/hnswlib.h"
#include <faiss/IndexScalarQuantizer.h>

static const size_t D = 128, BATCH = 32, IDS = 1 << 16;

static double ghz() {
    uint64_t n = 1000000, a = 0;
    auto t = std::chrono::steady_clock::now();
    uint64_t one = 1;
    asm volatile("2:\n add %2,%0\n add %2,%0\n add %2,%0\n add %2,%0\n add %2,%0\n add %2,%0\n add %2,%0\n add %2,%0\n dec %1\n jnz 2b"
                 : "+r"(a), "+r"(n) : "r"(one) : "cc");
    double ns = std::chrono::duration<double, std::nano>(std::chrono::steady_clock::now() - t).count();
    return 1000000.0 * 8 / ns;
}
static std::vector<float> readf(const char* p, size_t floats) {
    std::vector<float> v(floats);
    FILE* f = fopen(p, "rb");
    if (!f || fread(v.data(), 4, floats, f) != floats) { fprintf(stderr, "read %s\n", p); exit(1); }
    fclose(f);
    return v;
}
static size_t span(uintptr_t a, size_t len) { return (a + len - 1) / 64 - a / 64 + 1; }
static uint64_t rng_state = 7;
static uint64_t rnext() {
    uint64_t z = (rng_state += 0x9E3779B97F4A7C15ULL);
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}

struct Ctx { std::string sys, kern, pf, regime; size_t rows; std::vector<uint32_t>* ids; uint32_t zero; long icount; double payload, shared; bool pf_next = false; };
template <class PF, class ONE, class FOUR, class LN>
static int drive(Ctx& c, PF prefetch, ONE one, FOUR four, LN lines) {
    const std::string &sys = c.sys, &kern = c.kern, &pf = c.pf, &regime = c.regime; size_t rows = c.rows; auto& ids = *c.ids; uint32_t zero = c.zero; long icount = c.icount; double payload = c.payload, shared = c.shared;
    bool own = pf == "own", all = pf == "all";
    uint32_t acc = 0;
    auto run = [&](size_t batches) {
        size_t p = 0;
        for (size_t it = 0; it < batches; it++) {
            uint32_t b[BATCH];
            memcpy(b, &ids[p], sizeof b);
            b[0] = (b[0] + (acc & zero)) % rows;
            if (all) for (auto u : b) prefetch(u);
            if (kern == "single") {
                for (size_t i = 0; i < BATCH; i++) {
                    if (own && sys == "hnswlib" && i + 1 < BATCH) prefetch(b[i + 1]);  // hnswlib prefetches neighbour j+1
                    float d = one(b[i]);
                    uint32_t bits; memcpy(&bits, &d, 4); acc += bits;
                }
            } else {
                for (size_t i = 0; i < BATCH; i += 4) {
                    float o[4]; four(b + i, o);
                    for (int j = 0; j < 4; j++) { uint32_t bits; memcpy(&bits, &o[j], 4); acc += bits; }
                }
            }
            p += BATCH;
            if (p + BATCH > IDS) p = 0;
        }
    };
    run(IDS / BATCH);
    if (icount >= 0) {
        kill(getpid(), SIGUSR2);
        run(icount);
        kill(getpid(), SIGUSR2);
        printf("%u\n", acc);
        return 0;
    }
    size_t ln = 0;
    for (size_t i = 0; i < 4096; i++) ln += lines(ids[i]);
    auto t0 = std::chrono::steady_clock::now();
    run(200);
    double per = std::chrono::duration<double, std::nano>(std::chrono::steady_clock::now() - t0).count() / 200;
    size_t batches = std::max<size_t>((size_t)(3e6 / per), 50);
    std::string tr;
    for (int k = 0; k < 200; k++) {
        double g0 = ghz();
        auto t = std::chrono::steady_clock::now();
        run(batches);
        double ns = std::chrono::duration<double, std::nano>(std::chrono::steady_clock::now() - t).count() / (batches * BATCH);
        double g1 = ghz();
        char buf[128]; snprintf(buf, sizeof buf, "%s[%.4f,%.3f,%.3f]", k ? "," : "", ns, g0, g1);
        tr += buf;
    }
    printf("{\"system\":\"%s\",\"kernel\":\"%s\",\"regime\":\"%s\",\"prefetch\":\"%s\",\"rows\":%zu,\"batch\":%zu,\"lines_per_est\":%.3f,\"payload_bytes_per_est\":%.0f,\"shared_bytes\":%.0f,\"sink\":%u,\"trials_ns_ghz0_ghz1\":[%s]}\n",
           sys.c_str(), kern.c_str(), regime.c_str(), pf.c_str(), rows, BATCH, ln / 4096.0, payload, shared, acc, tr.c_str());
    return 0;
}

int main(int argc, char** argv) {
    std::string sys = argv[1], regime = argv[4], kern = argv[5], pf = argv[6];
    long icount = -1;
    for (int i = 1; i < argc - 1; i++) if (!strcmp(argv[i], "--icount")) icount = atol(argv[i + 1]);
    size_t rows = regime == "hot1" ? 32 : regime == "hot2" ? 2048 : 1000000;
    auto data = readf(argv[2], rows * D);
    auto q = readf(argv[3], D);
    std::vector<uint32_t> ids(IDS);
    for (auto& x : ids) x = rnext() % rows;
    volatile uint32_t zero_v = 0;
    uint32_t zero = zero_v;

    double payload = 0, shared = 0;
    Ctx c{sys, kern, pf, regime, rows, &ids, zero, icount, 0, 0};
    char* mem = nullptr;
    std::unique_ptr<hnswlib::L2Space> space;
    std::unique_ptr<faiss::IndexScalarQuantizer> idx;
    std::unique_ptr<faiss::DistanceComputer> dc;
    // hnswlib level-0 element for M = 32: links (maxM0 * 4 + 4), vector, label.
    const size_t M0 = 64, links = M0 * 4 + 4, off_data = links, elem = links + D * 4 + 8;
    if (sys == "hnswlib") {
        space.reset(new hnswlib::L2Space(D));
        auto fn = space->get_dist_func();
        void* par = space->get_dist_func_param();
        mem = (char*)malloc(rows * elem);
        for (size_t v = 0; v < rows; v++) memcpy(mem + v * elem + off_data, &data[v * D], D * 4);
        const float* qp = q.data();
        c.payload = D * 4;
        if (c.pf == "own") c.pf_next = true;
        return drive(c,
            [=](uint32_t v) { _mm_prefetch(mem + v * elem + off_data, _MM_HINT_T0); },
            [=](uint32_t v) { return fn(qp, mem + v * elem + off_data, par); },
            [=](const uint32_t* b, float* o) { for (int i = 0; i < 4; i++) o[i] = fn(qp, mem + b[i] * elem + off_data, par); },
            [=](uint32_t v) { return span((uintptr_t)mem + v * elem + off_data, D * 4); });
    } else {
        idx.reset(new faiss::IndexScalarQuantizer((int)D, faiss::ScalarQuantizer::QT_8bit, faiss::METRIC_L2));
        idx->train(std::min<size_t>(rows, 100000), data.data());
        idx->add(rows, data.data());
        dc.reset(idx->get_distance_computer());
        dc->set_query(q.data());
        const uint8_t* codes = idx->codes.data();
        auto* d = dc.get();
        c.payload = D;
        c.shared = 2 * D * 4;  // vmin and vdiff tables, L1-resident
        return drive(c,
            [=](uint32_t v) { _mm_prefetch((const char*)codes + v * D, _MM_HINT_T0); _mm_prefetch((const char*)codes + v * D + 64, _MM_HINT_T0); },
            [=](uint32_t v) { return (*d)(v); },
            [=](const uint32_t* b, float* o) { d->distances_batch_4(b[0], b[1], b[2], b[3], o[0], o[1], o[2], o[3]); },
            [=](uint32_t v) { return span((uintptr_t)codes + v * D, D); });
    }
}
