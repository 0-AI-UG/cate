// The C interface of the Rust core (crates/cate-mobile/src/ffi.rs). Strings
// are NUL-terminated UTF-8 and only borrowed for the call.

#include <stdbool.h>
#include <stdint.h>

typedef struct CateCore CateCore;

// `kind`: 0 the core asks the app (`id` is answered with cate_core_answer),
// 1 the call `id` succeeded with `json`, 2 it failed and `json` is why.
// It runs on the core's thread.
typedef void (*CateCallback)(void *_Nullable context, int32_t kind, uint64_t id,
                             const char *_Nonnull method, const char *_Nonnull json);

CateCore *_Nullable cate_core_create(CateCallback _Nonnull callback, void *_Nullable context);
void cate_core_call(const CateCore *_Nonnull core, uint64_t id, const char *_Nonnull method,
                    const char *_Nonnull json);
void cate_core_answer(const CateCore *_Nonnull core, uint64_t id, bool ok, const char *_Nonnull json);
// Not from inside the callback.
void cate_core_destroy(CateCore *_Nonnull core);
bool cate_is_pairing_link(const char *_Nonnull link);
