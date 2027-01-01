//! The functions of `dev.nmdb.Native` in `kotlin/`. All that they do is in `nmdb-bridge`.
//!
//! Each returns bytes: the answer and a 0, or an error and a 1. An error is the number of its kind in one byte, and its text.

#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::ptr;
use std::sync::Arc;

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JValue};
use jni::sys::jlong;
use jni::{jni_sig, jni_str, Env, EnvUnowned};
use nmdb_bridge::handles::{self, guarded};
use nmdb_bridge::{Answer, Error, ErrorKind, Result, Writer};

/// The bytes of an answer or an error, as Kotlin gets them. An array of Java has fewer bytes than 2^31.
fn packed(result: Result<Vec<u8>>) -> Vec<u8> {
    let (mut bytes, status) = match result {
        Ok(bytes) if bytes.len() >= i32::MAX as usize => {
            (Error::new(ErrorKind::TooLarge, "The result is too large. A query can have a limit").to_bytes(), 1)
        }
        Ok(bytes) => (bytes, 0),
        Err(error) => (error.to_bytes(), 1),
    };
    bytes.push(status);
    bytes
}

/// Runs the body of a function that Kotlin called with bytes.
fn answer<'l>(
    mut env: EnvUnowned<'l>,
    message: JByteArray<'l>,
    body: impl FnOnce(&mut Env<'l>, &[u8]) -> Result<Vec<u8>>,
) -> JByteArray<'l> {
    let run = |env: &mut Env<'l>| -> jni::errors::Result<_> {
        let message = env.convert_byte_array(&message)?;
        let result = guarded(|| body(env, &message));
        env.byte_array_from_slice(&packed(result))
    };
    env.with_env(run).resolve::<ThrowRuntimeExAndDefault>()
}

/// Opens a database. The answer is its number.
#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_open<'l>(env: EnvUnowned<'l>, _: JClass<'l>, settings: JByteArray<'l>) -> JByteArray<'l> {
    answer(env, settings, |_, settings| Ok(handles::open(settings)?.to_le_bytes().to_vec()))
}

#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_close<'l>(_: EnvUnowned<'l>, _: JClass<'l>, database: jlong) {
    let _ = guarded(|| {
        handles::close(database as u64);
        Ok(())
    });
}

#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_read<'l>(
    env: EnvUnowned<'l>,
    _: JClass<'l>,
    database: jlong,
    request: JByteArray<'l>,
) -> JByteArray<'l> {
    answer(env, request, |_, request| handles::get(database as u64)?.read(request).map(Answer::into_bytes))
}

/// Calls `run` of `body` with a transaction. It is saved if that returns true.
#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_write<'l>(
    env: EnvUnowned<'l>,
    _: JClass<'l>,
    database: jlong,
    nothing: JByteArray<'l>,
    body: JObject<'l>,
) -> JByteArray<'l> {
    answer(env, nothing, |env, _| {
        handles::get(database as u64)?.write(|writer| {
            let writer: *mut Writer = writer;
            let result = env
                .call_method(&body, jni_str!("run"), jni_sig!("(J)Z"), &[JValue::Long(writer.expose_provenance() as jlong)])
                .and_then(|value| value.z());
            match result {
                Ok(true) => Ok(()),
                Ok(false) => Err(Error::new(ErrorKind::Other, "The function did not finish the transaction")),
                Err(error) => Err(Error::new(ErrorKind::Other, error.to_string())),
            }
        })?;
        Ok(Vec::new())
    })
}

/// # Safety
///
/// `writer` must be a transaction that [`Java_dev_nmdb_Native_write`] gave to the caller, which has not returned yet. The call must be in the
/// thread of that function, so that no other call uses the transaction at the same time. The class `Transaction` in Kotlin checks both.
#[no_mangle]
pub unsafe extern "system" fn Java_dev_nmdb_Native_writerRead<'l>(
    env: EnvUnowned<'l>,
    _: JClass<'l>,
    writer: jlong,
    request: JByteArray<'l>,
) -> JByteArray<'l> {
    let writer = ptr::with_exposed_provenance::<Writer>(writer as usize);
    // SAFETY: the caller guarantees that the transaction exists, and that nothing changes it during the call.
    answer(env, request, |_, request| unsafe { &*writer }.read(request).map(Answer::into_bytes))
}

/// # Safety
///
/// As [`Java_dev_nmdb_Native_writerRead`].
#[no_mangle]
pub unsafe extern "system" fn Java_dev_nmdb_Native_writerApply<'l>(
    env: EnvUnowned<'l>,
    _: JClass<'l>,
    writer: jlong,
    command: JByteArray<'l>,
) -> JByteArray<'l> {
    let writer = ptr::with_exposed_provenance_mut::<Writer>(writer as usize);
    // SAFETY: the caller guarantees that the transaction exists, and that nothing else uses it during the call. The function that gave it only
    // waits for the body of the write.
    answer(env, command, |_, command| unsafe { &mut *writer }.apply(command))
}

/// Calls `deliver` of `receiver` with the answer to a request, and again with each new one, in another thread. The answer of this function is
/// a number for `forget`.
#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_watch<'l>(
    env: EnvUnowned<'l>,
    _: JClass<'l>,
    database: jlong,
    request: JByteArray<'l>,
    receiver: JObject<'l>,
) -> JByteArray<'l> {
    answer(env, request, |env, request| {
        let failed = |error: jni::errors::Error| Error::new(ErrorKind::Other, error.to_string());
        let vm = env.get_java_vm().map_err(failed)?;
        let receiver = env.new_global_ref(&receiver).map_err(failed)?;
        let deliver = move |answer: core::result::Result<&Arc<Answer>, &Error>| {
            let bytes = packed(answer.map(|answer| answer.to_vec()).map_err(Clone::clone));
            // The thread is only attached during the call. A Java program could not end otherwise as long as the database is open.
            let result = vm.attach_current_thread_for_scope(|env| -> jni::errors::Result<()> {
                let bytes = env.byte_array_from_slice(&bytes)?;
                env.call_method(&receiver, jni_str!("deliver"), jni_sig!("([B)V"), &[JValue::Object(&bytes)])?;
                Ok(())
            });
            // Kotlin catches what the program throws, so this is only when there is no memory. The next answer can be there again.
            let _ = result;
        };
        Ok(handles::get(database as u64)?.watch(request, Box::new(deliver)).to_le_bytes().to_vec())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_nmdb_Native_forget<'l>(_: EnvUnowned<'l>, _: JClass<'l>, database: jlong, watch: jlong) {
    let _ = guarded(|| {
        handles::get(database as u64)?.forget(watch as u64);
        Ok(())
    });
}
