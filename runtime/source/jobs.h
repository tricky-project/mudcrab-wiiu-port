// Work on all three of the Wii U's CPU cores. The main loop (and the graphics) run on core 1;
// two workers on cores 0 and 2 take jobs: one task each, or a share of a parallel loop.
#pragma once
#include <stdint.h>

#define JOB_WORKERS 2
#define JOB_THREADS (JOB_WORKERS + 1) // the main thread helps with parallel loops

typedef void (*JobFn)(void *arg);
// One item of a parallel loop: `index` of the work, `thread` 0..JOB_THREADS-1 (for scratch).
typedef void (*JobForFn)(void *arg, uint32_t index, uint32_t thread);

void jobs_init(void);
void jobs_shutdown(void);
// Starts `fn` on worker `worker` (0: core 0, 1: core 2); jobs_wait waits for it.
void jobs_start(int worker, JobFn fn, void *arg);
void jobs_wait(int worker);
// Runs fn(arg, i, thread) for i in 0..count-1 across all cores, returning when all are done.
void jobs_for(JobForFn fn, void *arg, uint32_t count);
// Which thread is running (0..JOB_THREADS-1): the main thread is 0.
uint32_t jobs_thread(void);
