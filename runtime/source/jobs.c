#include "jobs.h"

#include <stdlib.h>
#include <string.h>

#ifdef JOBS_INLINE
// Tests on a PC run everything in turn.
void jobs_init(void) {}
void jobs_shutdown(void) {}
void jobs_start(int worker, JobFn fn, void *arg) { (void)worker; fn(arg); }
void jobs_wait(int worker) { (void)worker; }
void jobs_for(JobForFn fn, void *arg, uint32_t count)
{
   for (uint32_t i = 0; i < count; i++) fn(arg, i, i % JOB_THREADS);
}
uint32_t jobs_thread(void) { return 0; }
#else
#include <coreinit/cache.h>
#include <coreinit/event.h>
#include <coreinit/memdefaultheap.h>
#include <coreinit/thread.h>

#define STACK_SIZE (256 * 1024)

typedef struct {
   OSThread *thread;
   uint8_t *stack;
   OSEvent wake, done;
   volatile int quit;
   // A task, or a share of a parallel loop.
   JobFn fn;
   void *arg;
   JobForFn forFn;
   void *forArg;
   uint32_t index; // 1..JOB_WORKERS
} Worker;

static Worker gWorkers[JOB_WORKERS];
static int gReady;
static volatile uint32_t gNext, gCount; // the parallel loop's next item and size

static void run_share(JobForFn fn, void *arg, uint32_t thread)
{
   for (;;) {
      uint32_t i = __atomic_fetch_add(&gNext, 1, __ATOMIC_ACQ_REL);
      if (i >= gCount) break;
      fn(arg, i, thread);
   }
}

static int worker_main(int argc, const char **argv)
{
   Worker *w = (Worker *)argv;
   (void)argc;
   for (;;) {
      OSWaitEvent(&w->wake);
      if (w->quit) break;
      if (w->fn) {
         JobFn fn = w->fn;
         w->fn = NULL;
         fn(w->arg);
      } else if (w->forFn) {
         JobForFn fn = w->forFn;
         w->forFn = NULL;
         run_share(fn, w->forArg, w->index);
      }
      OSSignalEvent(&w->done);
   }
   return 0;
}

void jobs_init(void)
{
   if (gReady) return;
   static const OSThreadAttributes cores[JOB_WORKERS] = {OS_THREAD_ATTRIB_AFFINITY_CPU0, OS_THREAD_ATTRIB_AFFINITY_CPU2};
   for (int i = 0; i < JOB_WORKERS; i++) {
      Worker *w = &gWorkers[i];
      memset(w, 0, sizeof(*w));
      w->index = (uint32_t)i + 1;
      w->thread = MEMAllocFromDefaultHeapEx(sizeof(OSThread), 8);
      w->stack = MEMAllocFromDefaultHeapEx(STACK_SIZE, 16);
      if (!w->thread || !w->stack) return; // falls back to running jobs on the main thread
      OSInitEvent(&w->wake, FALSE, OS_EVENT_MODE_AUTO);
      OSInitEvent(&w->done, FALSE, OS_EVENT_MODE_AUTO);
      if (!OSCreateThread(w->thread, worker_main, 0, (char *)w, w->stack + STACK_SIZE, STACK_SIZE, 16, cores[i]))
         return;
      OSSetThreadName(w->thread, i == 0 ? "Mudcrab worker (core 0)" : "Mudcrab worker (core 2)");
      OSResumeThread(w->thread);
   }
   gReady = 1;
}

void jobs_shutdown(void)
{
   if (!gReady) return;
   for (int i = 0; i < JOB_WORKERS; i++) {
      Worker *w = &gWorkers[i];
      w->quit = 1;
      OSSignalEvent(&w->wake);
      int result;
      OSJoinThread(w->thread, &result);
      MEMFreeToDefaultHeap(w->stack);
      MEMFreeToDefaultHeap(w->thread);
   }
   gReady = 0;
}

void jobs_start(int worker, JobFn fn, void *arg)
{
   if (!gReady) {
      fn(arg);
      return;
   }
   Worker *w = &gWorkers[worker];
   w->arg = arg;
   w->fn = fn;
   __atomic_thread_fence(__ATOMIC_SEQ_CST);
   OSSignalEvent(&w->wake);
}

void jobs_wait(int worker)
{
   if (!gReady) return;
   OSWaitEvent(&gWorkers[worker].done);
}

void jobs_for(JobForFn fn, void *arg, uint32_t count)
{
   if (count == 0) return;
   if (!gReady || count == 1) {
      for (uint32_t i = 0; i < count; i++) fn(arg, i, 0);
      return;
   }
   gCount = count;
   __atomic_store_n(&gNext, 0, __ATOMIC_SEQ_CST);
   for (int i = 0; i < JOB_WORKERS; i++) {
      gWorkers[i].forArg = arg;
      gWorkers[i].forFn = fn;
      __atomic_thread_fence(__ATOMIC_SEQ_CST);
      OSSignalEvent(&gWorkers[i].wake);
   }
   run_share(fn, arg, 0);
   for (int i = 0; i < JOB_WORKERS; i++) OSWaitEvent(&gWorkers[i].done);
}

uint32_t jobs_thread(void)
{
   if (!gReady) return 0;
   OSThread *t = OSGetCurrentThread();
   for (int i = 0; i < JOB_WORKERS; i++)
      if (gWorkers[i].thread == t) return (uint32_t)i + 1;
   return 0;
}
#endif
