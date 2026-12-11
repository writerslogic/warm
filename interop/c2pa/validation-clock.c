// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

#include <errno.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static time_t requested_seconds;
static long requested_nanoseconds;
static atomic_int clock_ready;

__attribute__((constructor)) static void configure_clock(void) {
    const char *text = getenv("HMS_C2PA_VALIDATION_EPOCH");
    if (text == NULL || *text == '\0') _exit(78);
    char *end;
    errno = 0;
    long long seconds = strtoll(text, &end, 10);
    if (errno || *end != ':' || seconds < -62135596800LL || seconds > 253402300799LL) _exit(78);
    const char *fraction = end + 1;
    errno = 0;
    long nanoseconds = strtol(fraction, &end, 10);
    if (errno || end == fraction || *end != '\0' || nanoseconds < 0 || nanoseconds >= 1000000000L) _exit(78);
    requested_seconds = (time_t)seconds;
    requested_nanoseconds = nanoseconds;
    atomic_store_explicit(&clock_ready, 1, memory_order_release);
}

static int validation_gettimeofday(struct timeval *value, void *zone) {
    if (!atomic_load_explicit(&clock_ready, memory_order_acquire)) return gettimeofday(value, zone);
    if (value == NULL) { errno = EINVAL; return -1; }
    value->tv_sec = requested_seconds;
    value->tv_usec = (suseconds_t)(requested_nanoseconds / 1000);
    return 0;
}

static int validation_clock_gettime(clockid_t clock, struct timespec *value) {
    if (!atomic_load_explicit(&clock_ready, memory_order_acquire) || clock != CLOCK_REALTIME) return clock_gettime(clock, value);
    if (value == NULL) { errno = EINVAL; return -1; }
    value->tv_sec = requested_seconds;
    value->tv_nsec = requested_nanoseconds;
    return 0;
}

static time_t validation_time(time_t *value) {
    if (!atomic_load_explicit(&clock_ready, memory_order_acquire)) return time(value);
    if (value != NULL) *value = requested_seconds;
    return requested_seconds;
}

struct interposer { const void *replacement; const void *replacee; };
__attribute__((used, section("__DATA,__interpose,interposing")))
static const struct interposer clocks[] = {
    { (const void *)(uintptr_t)&validation_gettimeofday, (const void *)(uintptr_t)&gettimeofday },
    { (const void *)(uintptr_t)&validation_clock_gettime, (const void *)(uintptr_t)&clock_gettime },
    { (const void *)(uintptr_t)&validation_time, (const void *)(uintptr_t)&time }
};
