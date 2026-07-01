use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::{Read, Seek, SeekFrom};
use std::ptr;

use mupdf_sys::*;

const PDF_MAGIC: &[u8] = b"application/pdf\0";

struct StreamState {
    cursor: std::io::Cursor<Vec<u8>>,
}

unsafe extern "C" fn read_from_state(
    state: *mut c_void,
    buffer: *mut u8,
    max: usize,
    bytes_read: *mut usize,
    error: *mut c_char,
    error_len: usize,
) -> c_int {
    if state.is_null() || buffer.is_null() || bytes_read.is_null() {
        unsafe { write_error(error, error_len, b"invalid read callback arguments") };
        return 1;
    }
    let state = unsafe { &mut *state.cast::<StreamState>() };
    let output = unsafe { std::slice::from_raw_parts_mut(buffer, max) };
    match state.cursor.read(output) {
        Ok(read) => {
            unsafe {
                *bytes_read = read;
            }
            0
        }
        Err(error_value) => {
            let message = error_value.to_string();
            unsafe { write_error(error, error_len, message.as_bytes()) };
            1
        }
    }
}

unsafe extern "C" fn fail_read(
    _state: *mut c_void,
    _buffer: *mut u8,
    _max: usize,
    _bytes_read: *mut usize,
    error: *mut c_char,
    error_len: usize,
) -> c_int {
    unsafe { write_error(error, error_len, b"forced read failure") };
    1
}

unsafe extern "C" fn seek_in_state(
    state: *mut c_void,
    offset: i64,
    whence: c_int,
    position: *mut i64,
    error: *mut c_char,
    error_len: usize,
) -> c_int {
    if state.is_null() || position.is_null() {
        unsafe { write_error(error, error_len, b"invalid seek callback arguments") };
        return 1;
    }
    let seek_from = match whence {
        0 => SeekFrom::Start(offset.max(0) as u64),
        2 => SeekFrom::End(offset),
        _ => SeekFrom::Start(offset.max(0) as u64),
    };
    let state = unsafe { &mut *state.cast::<StreamState>() };
    match state.cursor.seek(seek_from) {
        Ok(new_position) => {
            unsafe {
                *position = new_position.min(i64::MAX as u64) as i64;
            }
            0
        }
        Err(error_value) => {
            let message = error_value.to_string();
            unsafe { write_error(error, error_len, message.as_bytes()) };
            1
        }
    }
}

unsafe extern "C" fn fail_seek(
    _state: *mut c_void,
    _offset: i64,
    _whence: c_int,
    _position: *mut i64,
    error: *mut c_char,
    error_len: usize,
) -> c_int {
    unsafe { write_error(error, error_len, b"forced seek failure") };
    1
}

unsafe extern "C" fn drop_state(state: *mut c_void) {
    if !state.is_null() {
        unsafe {
            drop(Box::from_raw(state.cast::<StreamState>()));
        }
    }
}

unsafe fn write_error(error: *mut c_char, error_len: usize, message: &[u8]) {
    if error.is_null() || error_len == 0 {
        return;
    }
    let copy_len = message.len().min(error_len - 1);
    unsafe {
        ptr::copy_nonoverlapping(message.as_ptr().cast::<c_char>(), error, copy_len);
        *error.add(copy_len) = 0;
    }
}

#[test]
fn seekable_stream_converts_callback_failures_to_mupdf_errors() {
    let ctx = unsafe { mupdf_new_base_context() };
    assert!(!ctx.is_null(), "MuPDF context should be created");

    let read_error =
        open_with_callbacks(ctx, test_pdf_bytes(), Some(fail_read), Some(seek_in_state))
            .expect_err("read callback failure should surface as a MuPDF error");
    assert!(
        read_error.contains("forced read failure"),
        "unexpected read error: {read_error}"
    );

    let seek_error = open_with_callbacks(
        ctx,
        test_pdf_bytes(),
        Some(read_from_state),
        Some(fail_seek),
    )
    .expect_err("seek callback failure should surface as a MuPDF error");
    assert!(
        seek_error.contains("forced seek failure"),
        "unexpected seek error: {seek_error}"
    );

    // The base context helper owns process-global lock state; the stream
    // wrapper behavior under test has already released its stream states.
}

fn open_with_callbacks(
    ctx: *mut fz_context,
    bytes: Vec<u8>,
    read: mupdf_stream_read_fn,
    seek: mupdf_stream_seek_fn,
) -> Result<(), String> {
    let state = Box::into_raw(Box::new(StreamState {
        cursor: std::io::Cursor::new(bytes),
    }));
    let mut error: *mut mupdf_error_t = ptr::null_mut();
    let doc = unsafe {
        mupdf_open_document_from_seekable_stream(
            ctx,
            PDF_MAGIC.as_ptr().cast(),
            state.cast(),
            read,
            seek,
            Some(drop_state),
            1024,
            &mut error,
        )
    };
    if let Some(error) = ptr::NonNull::new(error) {
        return Err(unsafe { take_error(error.as_ptr()) });
    }
    if !doc.is_null() {
        unsafe {
            fz_drop_document(ctx, doc);
        }
    }
    Ok(())
}

unsafe fn take_error(error: *mut mupdf_error_t) -> String {
    let message = unsafe { CStr::from_ptr((*error).message) }
        .to_string_lossy()
        .into_owned();
    unsafe {
        mupdf_drop_error(error);
    }
    message
}

fn test_pdf_bytes() -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>\nendobj\n",
    );

    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Root 1 0 R /Size 4 >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn push_pdf_object(pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, object: &[u8]) {
    offsets.push(pdf.len());
    pdf.extend_from_slice(object);
}
