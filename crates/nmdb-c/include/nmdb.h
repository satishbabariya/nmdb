// The functions of nmdb for Swift. They are not meant for programs: use the package in `swift/`.
//
// Requests, commands and answers are bytes. `crates/nmdb-bridge/src/wire.rs` describes them.

#ifndef NMDB_H
#define NMDB_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// The answer of a function, or its error: the number of the kind in one byte, and the text. `nmdb_free` must get it once.
typedef struct {
    uint8_t *data;
    size_t len;
} nmdb_bytes;

/// A transaction. It is for the thread and the time of the call that gave it.
typedef struct nmdb_writer nmdb_writer;

// Functions that return a bool return true if there was no error. `answer` has the answer then, and otherwise the error.

bool nmdb_open(const uint8_t *settings, size_t len, uint64_t *database, nmdb_bytes *answer);

/// Waits until the file is closed. If another thread reads or writes now, that goes on, and the file is closed after it.
void nmdb_close(uint64_t database);

/// Any thread can call it.
bool nmdb_read(uint64_t database, const uint8_t *request, size_t len, nmdb_bytes *answer);

/// Calls `body` with a transaction, which is saved if `body` returns true. If it returns false, nothing changes, and `answer` is an error
/// that says so.
bool nmdb_write(uint64_t database, bool (*body)(void *context, nmdb_writer *writer), void *context, nmdb_bytes *answer);
bool nmdb_writer_read(const nmdb_writer *writer, const uint8_t *request, size_t len, nmdb_bytes *answer);
bool nmdb_writer_apply(nmdb_writer *writer, const uint8_t *command, size_t len, nmdb_bytes *answer);

/// Calls `deliver` with the answer to a request, and again with each new one, until `nmdb_forget` gets the number that this returns. It comes from
/// another thread. The bytes are only there during the call. `ok` is false if they are an error. `release` gets the context once, when nothing
/// calls `deliver` any more.
uint64_t nmdb_watch(uint64_t database, const uint8_t *request, size_t len,
                    void (*deliver)(void *context, bool ok, const uint8_t *data, size_t len), void (*release)(void *context), void *context);
void nmdb_forget(uint64_t database, uint64_t watch);

void nmdb_free(nmdb_bytes bytes);

#ifdef __cplusplus
}
#endif

#endif
