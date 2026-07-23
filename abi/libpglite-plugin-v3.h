#ifndef LIBPGLITE_PLUGIN_V3_H
#define LIBPGLITE_PLUGIN_V3_H

#include <stddef.h>
#include <stdint.h>

#if UINTPTR_MAX != UINT64_MAX
#error "libpglite ABI v3 requires 64-bit pointers"
#endif

#if defined(_WIN32)
#error "libpglite ABI v3 does not support Windows"
#endif

#if defined(__GNUC__) || defined(__clang__)
#define LIBPGLITE_PLUGIN_API __attribute__((visibility("default")))
#else
#define LIBPGLITE_PLUGIN_API
#endif

#ifdef __cplusplus
#define LIBPGLITE_PLUGIN_NOEXCEPT noexcept
extern "C" {
#else
#define LIBPGLITE_PLUGIN_NOEXCEPT
#endif

#define LIBPGLITE_PLUGIN_ABI_VERSION UINT32_C(3)
#define LIBPGLITE_PLUGIN_MAX_POSTGRES_BYTES UINT64_C(16777216)

#define LIBPGLITE_PLUGIN_START_REQUEST_SIZE UINT32_C(48)
#define LIBPGLITE_PLUGIN_EXECUTE_REQUEST_SIZE UINT32_C(64)
#define LIBPGLITE_PLUGIN_TERMINAL_REQUEST_SIZE UINT32_C(48)
#define LIBPGLITE_PLUGIN_DISPOSITION_SIZE UINT32_C(96)

/* Disposition kinds. Zero is reserved for released or invalid storage. */
#define LIBPGLITE_PLUGIN_DISPOSITION_INVALID UINT32_C(0)
#define LIBPGLITE_PLUGIN_DISPOSITION_STARTED UINT32_C(1)
#define LIBPGLITE_PLUGIN_DISPOSITION_EXECUTED UINT32_C(2)
#define LIBPGLITE_PLUGIN_DISPOSITION_REFUSED UINT32_C(3)
#define LIBPGLITE_PLUGIN_DISPOSITION_RETAINING UINT32_C(4)
#define LIBPGLITE_PLUGIN_DISPOSITION_RETIRED UINT32_C(5)
#define LIBPGLITE_PLUGIN_DISPOSITION_INDETERMINATE UINT32_C(6)

/* Disposition flags. All unlisted bits must be zero. */
#define LIBPGLITE_PLUGIN_DISPOSITION_HAS_SESSION UINT32_C(0x01)
#define LIBPGLITE_PLUGIN_DISPOSITION_HAS_POSTGRES_BYTES UINT32_C(0x02)
#define LIBPGLITE_PLUGIN_DISPOSITION_TERMINAL UINT32_C(0x04)
#define LIBPGLITE_PLUGIN_DISPOSITION_SUPERVISED UINT32_C(0x08)
#define LIBPGLITE_PLUGIN_DISPOSITION_RELEASE_REQUIRED UINT32_C(0x10)

/* Exact valid flag sets by disposition kind. */
#define LIBPGLITE_PLUGIN_STARTED_FLAGS \
    LIBPGLITE_PLUGIN_DISPOSITION_HAS_SESSION
#define LIBPGLITE_PLUGIN_EXECUTED_EMPTY_FLAGS UINT32_C(0)
#define LIBPGLITE_PLUGIN_EXECUTED_CARGO_FLAGS \
    (LIBPGLITE_PLUGIN_DISPOSITION_HAS_POSTGRES_BYTES | \
     LIBPGLITE_PLUGIN_DISPOSITION_RELEASE_REQUIRED)
#define LIBPGLITE_PLUGIN_REFUSED_FLAGS UINT32_C(0)
#define LIBPGLITE_PLUGIN_RETAINING_FLAGS UINT32_C(0)
#define LIBPGLITE_PLUGIN_RETIRED_FLAGS \
    LIBPGLITE_PLUGIN_DISPOSITION_TERMINAL
#define LIBPGLITE_PLUGIN_INDETERMINATE_FLAGS \
    (LIBPGLITE_PLUGIN_DISPOSITION_TERMINAL | \
     LIBPGLITE_PLUGIN_DISPOSITION_SUPERVISED)

/* Retirement proof bits. */
#define LIBPGLITE_PLUGIN_PROOF_LEADER_REAPED UINT64_C(0x01)
#define LIBPGLITE_PLUGIN_PROOF_PROCESS_GROUP_ABSENT UINT64_C(0x02)
#define LIBPGLITE_PLUGIN_PROOF_REQUEST_PIPE_CLOSED UINT64_C(0x04)
#define LIBPGLITE_PLUGIN_PROOF_RESPONSE_PIPE_EOF UINT64_C(0x08)
#define LIBPGLITE_PLUGIN_PROOF_STDERR_EOF UINT64_C(0x10)
#define LIBPGLITE_PLUGIN_PROOF_STDERR_DRIVER_JOINED UINT64_C(0x20)
#define LIBPGLITE_PLUGIN_PROOF_NO_TRAILING_FRAME_DATA UINT64_C(0x40)
#define LIBPGLITE_PLUGIN_RETIRED_PROOF_REQUIRED UINT64_C(0x7f)

/* Fault domains. */
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_NONE UINT32_C(0)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_ABI UINT32_C(1)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_ADMISSION UINT32_C(2)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_SESSION UINT32_C(3)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_TRANSPORT UINT32_C(4)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_WORKER UINT32_C(5)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_RETIREMENT UINT32_C(6)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_SUPERVISOR UINT32_C(7)
#define LIBPGLITE_PLUGIN_FAULT_DOMAIN_INTERNAL UINT32_C(8)

/* ABI fault codes. */
#define LIBPGLITE_PLUGIN_ABI_NULL_ARGUMENT UINT32_C(1)
#define LIBPGLITE_PLUGIN_ABI_STRUCT_SIZE UINT32_C(2)
#define LIBPGLITE_PLUGIN_ABI_VERSION_MISMATCH UINT32_C(3)
#define LIBPGLITE_PLUGIN_ABI_FLAGS_NONZERO UINT32_C(4)
#define LIBPGLITE_PLUGIN_ABI_RESERVED_NONZERO UINT32_C(5)
#define LIBPGLITE_PLUGIN_ABI_POINTER_LENGTH UINT32_C(6)
#define LIBPGLITE_PLUGIN_ABI_PAYLOAD_EMPTY UINT32_C(7)
#define LIBPGLITE_PLUGIN_ABI_PAYLOAD_OVERSIZE UINT32_C(8)
#define LIBPGLITE_PLUGIN_ABI_DEADLINE_ZERO UINT32_C(9)
#define LIBPGLITE_PLUGIN_ABI_DATA_DIR_FD UINT32_C(10)

/* Admission fault codes. */
#define LIBPGLITE_PLUGIN_ADMISSION_ALLOCATION UINT32_C(1)
#define LIBPGLITE_PLUGIN_ADMISSION_DATA_DIR_NOT_DIR UINT32_C(2)
#define LIBPGLITE_PLUGIN_ADMISSION_DATA_DIR_DUP UINT32_C(3)
#define LIBPGLITE_PLUGIN_ADMISSION_SUPERVISOR UINT32_C(4)
#define LIBPGLITE_PLUGIN_ADMISSION_WORKER_NOT_FOUND UINT32_C(5)
#define LIBPGLITE_PLUGIN_ADMISSION_WORKER_NOT_EXEC UINT32_C(6)
#define LIBPGLITE_PLUGIN_ADMISSION_PIPE UINT32_C(7)
#define LIBPGLITE_PLUGIN_ADMISSION_SPAWN UINT32_C(8)
#define LIBPGLITE_PLUGIN_ADMISSION_POSTSPAWN_SETUP UINT32_C(9)
#define LIBPGLITE_PLUGIN_ADMISSION_WORKER_OPEN_REFUSED UINT32_C(10)

/* Session fault codes. */
#define LIBPGLITE_PLUGIN_SESSION_FOREIGN_HANDLE UINT32_C(1)
#define LIBPGLITE_PLUGIN_SESSION_STALE_GENERATION UINT32_C(2)
#define LIBPGLITE_PLUGIN_SESSION_INACTIVE UINT32_C(3)
#define LIBPGLITE_PLUGIN_SESSION_CONCURRENT_USE UINT32_C(4)
#define LIBPGLITE_PLUGIN_SESSION_CORRELATION_ZERO UINT32_C(5)
#define LIBPGLITE_PLUGIN_SESSION_CORRELATION_REPLAY UINT32_C(6)
#define LIBPGLITE_PLUGIN_SESSION_TERMINAL_IN_PROGRESS UINT32_C(7)
#define LIBPGLITE_PLUGIN_SESSION_STARTUP_REQUIRED UINT32_C(8)
#define LIBPGLITE_PLUGIN_SESSION_SECOND_STARTUP UINT32_C(9)
#define LIBPGLITE_PLUGIN_SESSION_DEADLINE_BEFORE_COMMIT UINT32_C(10)

/* Transport fault codes. */
#define LIBPGLITE_PLUGIN_TRANSPORT_WRITE_BEFORE_COMMIT UINT32_C(1)
#define LIBPGLITE_PLUGIN_TRANSPORT_PARTIAL_WRITE UINT32_C(2)
#define LIBPGLITE_PLUGIN_TRANSPORT_EOF UINT32_C(3)
#define LIBPGLITE_PLUGIN_TRANSPORT_TRUNCATED_HEADER UINT32_C(4)
#define LIBPGLITE_PLUGIN_TRANSPORT_TRUNCATED_BODY UINT32_C(5)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_MAGIC UINT32_C(6)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_VERSION UINT32_C(7)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_HEADER_SIZE UINT32_C(8)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_OPERATION UINT32_C(9)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_FLAGS UINT32_C(10)
#define LIBPGLITE_PLUGIN_TRANSPORT_BAD_RESERVED UINT32_C(11)
#define LIBPGLITE_PLUGIN_TRANSPORT_BODY_OVERSIZE UINT32_C(12)
#define LIBPGLITE_PLUGIN_TRANSPORT_GENERATION_MISMATCH UINT32_C(13)
#define LIBPGLITE_PLUGIN_TRANSPORT_CORRELATION_MISMATCH UINT32_C(14)
#define LIBPGLITE_PLUGIN_TRANSPORT_DISPOSITION_MISMATCH UINT32_C(15)
#define LIBPGLITE_PLUGIN_TRANSPORT_DEADLINE_AFTER_COMMIT UINT32_C(16)
#define LIBPGLITE_PLUGIN_TRANSPORT_STDOUT_READ UINT32_C(17)

/* Worker fault codes. */
#define LIBPGLITE_PLUGIN_WORKER_STARTUP_PACKET UINT32_C(1)
#define LIBPGLITE_PLUGIN_WORKER_ENGINE_START UINT32_C(2)
#define LIBPGLITE_PLUGIN_WORKER_ENGINE_EXECUTE UINT32_C(3)
#define LIBPGLITE_PLUGIN_WORKER_ENGINE_RETIRE UINT32_C(4)
#define LIBPGLITE_PLUGIN_WORKER_REQUEST_DEADLINE UINT32_C(5)
#define LIBPGLITE_PLUGIN_WORKER_PANIC UINT32_C(6)
#define LIBPGLITE_PLUGIN_WORKER_RESPONSE_WRITE UINT32_C(7)
#define LIBPGLITE_PLUGIN_WORKER_PARENT_LOST UINT32_C(8)

/* Retirement fault codes. */
#define LIBPGLITE_PLUGIN_RETIREMENT_WORKER_REFUSED UINT32_C(1)
#define LIBPGLITE_PLUGIN_RETIREMENT_DEADLINE_BEFORE_SIGNAL UINT32_C(2)
#define LIBPGLITE_PLUGIN_RETIREMENT_CHILD_OBSERVATION UINT32_C(3)
#define LIBPGLITE_PLUGIN_RETIREMENT_SIGNAL_REFUSED UINT32_C(4)

/* Supervisor fault codes. */
#define LIBPGLITE_PLUGIN_SUPERVISOR_CHILD_EXITED_EARLY UINT32_C(1)
#define LIBPGLITE_PLUGIN_SUPERVISOR_DEADLINE_AFTER_SIGNAL UINT32_C(2)
#define LIBPGLITE_PLUGIN_SUPERVISOR_GROUP_SIGNAL UINT32_C(3)
#define LIBPGLITE_PLUGIN_SUPERVISOR_GROUP_PRESENT UINT32_C(4)
#define LIBPGLITE_PLUGIN_SUPERVISOR_REAP UINT32_C(5)
#define LIBPGLITE_PLUGIN_SUPERVISOR_STDERR_DRIVER UINT32_C(6)
#define LIBPGLITE_PLUGIN_SUPERVISOR_CONTROL_TERMINAL UINT32_C(7)
#define LIBPGLITE_PLUGIN_SUPERVISOR_OWNER_UNWOUND UINT32_C(8)
#define LIBPGLITE_PLUGIN_SUPERVISOR_STDERR_OVERSIZE UINT32_C(9)

/* Internal fault codes. */
#define LIBPGLITE_PLUGIN_INTERNAL_ALLOCATION UINT32_C(1)
#define LIBPGLITE_PLUGIN_INTERNAL_INVARIANT UINT32_C(2)
#define LIBPGLITE_PLUGIN_INTERNAL_PANIC UINT32_C(3)
#define LIBPGLITE_PLUGIN_INTERNAL_REGISTRY UINT32_C(4)
#define LIBPGLITE_PLUGIN_INTERNAL_CLOCK UINT32_C(5)

typedef struct LibpglitePluginSessionHandle LibpglitePluginSessionHandle;

typedef struct LibpglitePluginSessionStartRequest {
    uint32_t struct_size;
    uint32_t abi_version;
    uint32_t flags;
    uint32_t reserved0;
    uint64_t correlation;
    uint64_t deadline_mono_ns;
    int32_t data_dir_fd;
    uint32_t reserved1;
    uint64_t reserved2;
} LibpglitePluginSessionStartRequest;

typedef struct LibpglitePluginSessionExecuteRequest {
    uint32_t struct_size;
    uint32_t abi_version;
    uint32_t flags;
    uint32_t reserved0;
    uint64_t generation;
    uint64_t correlation;
    uint64_t deadline_mono_ns;
    const uint8_t *postgres_bytes;
    uint64_t postgres_bytes_len;
    uint64_t reserved1;
} LibpglitePluginSessionExecuteRequest;

typedef struct LibpglitePluginSessionTerminalRequest {
    uint32_t struct_size;
    uint32_t abi_version;
    uint32_t flags;
    uint32_t reserved0;
    uint64_t generation;
    uint64_t correlation;
    uint64_t deadline_mono_ns;
    uint64_t reserved1;
} LibpglitePluginSessionTerminalRequest;

typedef struct LibpglitePluginSessionDisposition {
    uint32_t struct_size;
    uint32_t abi_version;
    uint32_t kind;
    uint32_t fault_domain;
    uint32_t fault_code;
    uint32_t flags;
    uint64_t generation;
    uint64_t correlation;
    uint64_t retirement_proof;
    LibpglitePluginSessionHandle *session;
    const uint8_t *postgres_bytes;
    uint64_t postgres_bytes_len;
    void *release_token;
    uint64_t reserved[2];
} LibpglitePluginSessionDisposition;

/*
 * Valid disposition field combinations are closed:
 *
 * INVALID:       all fields zero; released storage only, never an API result.
 * STARTED:       STARTED_FLAGS, nonnull session, no bytes/token/fault/proof.
 * EXECUTED:      EXECUTED_EMPTY_FLAGS with no bytes/token, or
 *                EXECUTED_CARGO_FLAGS with nonnull bytes, length 1..16 MiB,
 *                and a nonnull release token; no session/fault/proof.
 * REFUSED:       REFUSED_FLAGS, typed nonzero fault, no session/bytes/token/proof.
 * RETAINING:     RETAINING_FLAGS, typed nonzero fault, no
 *                session/bytes/token/proof; session_io remains bitwise exact.
 * RETIRED:       RETIRED_FLAGS, no session/bytes/token/fault, and
 *                retirement_proof == LIBPGLITE_PLUGIN_RETIRED_PROOF_REQUIRED.
 * INDETERMINATE: INDETERMINATE_FLAGS, typed nonzero fault, no
 *                session/bytes/token/proof; session_io is null and custody is
 *                supervised.
 *
 * Every API result has struct_size == 96, abi_version == 3, zero reserved
 * fields, and no unlisted flag bits. Fault domain and code are either both
 * zero or both nonzero. Only STARTED carries session. Only nonempty EXECUTED
 * carries bytes or requires release. Only RETIRED carries proof bits.
 */

LIBPGLITE_PLUGIN_API uint32_t
libpglite_plugin_abi_version(void) LIBPGLITE_PLUGIN_NOEXCEPT;

LIBPGLITE_PLUGIN_API LibpglitePluginSessionDisposition
libpglite_plugin_session_start(
    const LibpglitePluginSessionStartRequest *request
) LIBPGLITE_PLUGIN_NOEXCEPT;

LIBPGLITE_PLUGIN_API LibpglitePluginSessionDisposition
libpglite_plugin_session_execute(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionExecuteRequest *request
) LIBPGLITE_PLUGIN_NOEXCEPT;

LIBPGLITE_PLUGIN_API LibpglitePluginSessionDisposition
libpglite_plugin_session_retire(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionTerminalRequest *request
) LIBPGLITE_PLUGIN_NOEXCEPT;

LIBPGLITE_PLUGIN_API LibpglitePluginSessionDisposition
libpglite_plugin_session_cancel(
    LibpglitePluginSessionHandle **session_io,
    const LibpglitePluginSessionTerminalRequest *request
) LIBPGLITE_PLUGIN_NOEXCEPT;

LIBPGLITE_PLUGIN_API void
libpglite_plugin_session_disposition_release(
    LibpglitePluginSessionDisposition *disposition
) LIBPGLITE_PLUGIN_NOEXCEPT;

#ifdef __cplusplus
}
#define LIBPGLITE_PLUGIN_STATIC_ASSERT(condition, message) static_assert(condition, message)
#define LIBPGLITE_PLUGIN_ALIGNOF(type) alignof(type)
#else
#define LIBPGLITE_PLUGIN_STATIC_ASSERT(condition, message) _Static_assert(condition, message)
#define LIBPGLITE_PLUGIN_ALIGNOF(type) _Alignof(type)
#endif

LIBPGLITE_PLUGIN_STATIC_ASSERT(
    sizeof(LibpglitePluginSessionStartRequest) == 48, "start size");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_ALIGNOF(LibpglitePluginSessionStartRequest) == 8,
    "start alignment");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionStartRequest, correlation) == 16,
    "start correlation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionStartRequest, deadline_mono_ns) == 24,
    "start deadline offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionStartRequest, data_dir_fd) == 32,
    "start data-dir fd offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionStartRequest, reserved2) == 40,
    "start reserved offset");

LIBPGLITE_PLUGIN_STATIC_ASSERT(
    sizeof(LibpglitePluginSessionExecuteRequest) == 64, "execute size");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_ALIGNOF(LibpglitePluginSessionExecuteRequest) == 8,
    "execute alignment");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionExecuteRequest, generation) == 16,
    "execute generation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionExecuteRequest, correlation) == 24,
    "execute correlation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionExecuteRequest, deadline_mono_ns) == 32,
    "execute deadline offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionExecuteRequest, postgres_bytes) == 40,
    "execute cargo offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionExecuteRequest, postgres_bytes_len) == 48,
    "execute cargo length offset");

LIBPGLITE_PLUGIN_STATIC_ASSERT(
    sizeof(LibpglitePluginSessionTerminalRequest) == 48, "terminal size");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_ALIGNOF(LibpglitePluginSessionTerminalRequest) == 8,
    "terminal alignment");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionTerminalRequest, generation) == 16,
    "terminal generation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionTerminalRequest, correlation) == 24,
    "terminal correlation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionTerminalRequest, deadline_mono_ns) == 32,
    "terminal deadline offset");

LIBPGLITE_PLUGIN_STATIC_ASSERT(
    sizeof(LibpglitePluginSessionDisposition) == 96, "disposition size");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_ALIGNOF(LibpglitePluginSessionDisposition) == 8,
    "disposition alignment");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, generation) == 24,
    "disposition generation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, correlation) == 32,
    "disposition correlation offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, retirement_proof) == 40,
    "disposition proof offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, session) == 48,
    "disposition session offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, postgres_bytes) == 56,
    "disposition cargo offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, postgres_bytes_len) == 64,
    "disposition cargo length offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, release_token) == 72,
    "disposition release-token offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    offsetof(LibpglitePluginSessionDisposition, reserved) == 80,
    "disposition reserved offset");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_MAX_POSTGRES_BYTES == UINT64_C(16777216),
    "PostgreSQL cargo cap");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_STARTED_FLAGS == UINT32_C(0x01),
    "started flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_EXECUTED_EMPTY_FLAGS == UINT32_C(0),
    "empty executed flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_EXECUTED_CARGO_FLAGS == UINT32_C(0x12),
    "cargo executed flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_REFUSED_FLAGS == UINT32_C(0),
    "refused flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_RETAINING_FLAGS == UINT32_C(0),
    "retaining flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_RETIRED_FLAGS == UINT32_C(0x04),
    "retired flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_INDETERMINATE_FLAGS == UINT32_C(0x0c),
    "indeterminate flags");
LIBPGLITE_PLUGIN_STATIC_ASSERT(
    LIBPGLITE_PLUGIN_RETIRED_PROOF_REQUIRED == UINT64_C(0x7f),
    "complete retirement proof");

#undef LIBPGLITE_PLUGIN_ALIGNOF
#undef LIBPGLITE_PLUGIN_STATIC_ASSERT

#endif
