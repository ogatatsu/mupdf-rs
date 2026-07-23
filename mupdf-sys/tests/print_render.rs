use std::ffi::CStr;
use std::ptr;
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use mupdf_sys::*;

const PDF_MAGIC: &[u8] = b"application/pdf\0";
const IDENTITY: fz_matrix = fz_matrix {
    a: 1.0,
    b: 0.0,
    c: 0.0,
    d: 1.0,
    e: 0.0,
    f: 0.0,
};
const PRINT_RASTER_FORMAT_BGRX32: i32 = 0;
const PRINT_RASTER_FORMAT_GRAY8: i32 = 1;

static CONTEXT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug)]
struct MuPdfError {
    kind: i32,
    message: String,
}

struct TestDocument {
    context: *mut fz_context,
    buffer: *mut fz_buffer,
    document: *mut fz_document,
    page: *mut fz_page,
}

impl TestDocument {
    fn open() -> Self {
        Self::open_bytes(print_semantics_pdf())
    }

    fn open_bytes(bytes: Vec<u8>) -> Self {
        let context = unsafe { mupdf_new_base_context() };
        assert!(!context.is_null(), "MuPDF context should be created");

        let buffer = call_ptr(|error| unsafe {
            mupdf_buffer_from_copied_bytes(context, bytes.as_ptr(), bytes.len(), error)
        })
        .expect("test PDF buffer should be created");
        let document = call_ptr(|error| unsafe {
            mupdf_open_document_from_bytes(context, buffer, PDF_MAGIC.as_ptr().cast(), error)
        })
        .expect("test PDF should open");
        let page = call_ptr(|error| unsafe { mupdf_load_page(context, document, 0, error) })
            .expect("test PDF page should load");

        Self {
            context,
            buffer,
            document,
            page,
        }
    }

    fn print_display_list(&self, cookie: *mut fz_cookie) -> Result<OwnedDisplayList, MuPdfError> {
        call_ptr(|error| unsafe {
            mupdf_pdf_page_to_print_display_list(self.context, self.page, cookie, error)
        })
        .map(|pointer| OwnedDisplayList {
            context: self.context,
            pointer,
        })
    }

    fn view_display_list(&self) -> OwnedDisplayList {
        let pointer = call_ptr(|error| unsafe {
            mupdf_page_to_display_list(self.context, self.page, true, error)
        })
        .expect("View display list should be created");
        OwnedDisplayList {
            context: self.context,
            pointer,
        }
    }

    fn render_band(
        &self,
        list: &OwnedDisplayList,
        bounds: fz_irect,
        cookie: *mut fz_cookie,
    ) -> Result<OwnedPixmap, MuPdfError> {
        call_ptr(|error| unsafe {
            mupdf_display_list_to_print_bgra_band(
                self.context,
                list.pointer,
                IDENTITY,
                bounds,
                cookie,
                error,
            )
        })
        .map(|pointer| OwnedPixmap {
            context: self.context,
            pointer,
        })
    }

    fn render_band_into(
        &self,
        list: &OwnedDisplayList,
        bounds: fz_irect,
        raster_format: i32,
        samples: &mut [u8],
        stride: i32,
        cookie: *mut fz_cookie,
    ) -> Result<(), MuPdfError> {
        call_void(|error| unsafe {
            mupdf_display_list_render_print_band_into(
                self.context,
                list.pointer,
                IDENTITY,
                bounds,
                raster_format,
                samples.as_mut_ptr(),
                samples.len(),
                stride,
                cookie,
                error,
            )
        })
    }

    fn new_cookie(&self) -> OwnedCookie {
        let pointer = call_ptr(|error| unsafe { mupdf_new_cookie(self.context, error) })
            .expect("MuPDF cookie should be created");
        OwnedCookie {
            context: self.context,
            pointer,
        }
    }
}

impl Drop for TestDocument {
    fn drop(&mut self) {
        unsafe {
            fz_drop_page(self.context, self.page);
            fz_drop_document(self.context, self.document);
            fz_drop_buffer(self.context, self.buffer);
            mupdf_drop_base_context(self.context);
        }
    }
}

struct OwnedCookie {
    context: *mut fz_context,
    pointer: *mut fz_cookie,
}

impl Drop for OwnedCookie {
    fn drop(&mut self) {
        unsafe {
            fz_free(self.context, self.pointer.cast());
        }
    }
}

#[derive(Debug)]
struct OwnedDisplayList {
    context: *mut fz_context,
    pointer: *mut fz_display_list,
}

impl Drop for OwnedDisplayList {
    fn drop(&mut self) {
        unsafe {
            fz_drop_display_list(self.context, self.pointer);
        }
    }
}

#[derive(Debug)]
struct OwnedPixmap {
    context: *mut fz_context,
    pointer: *mut fz_pixmap,
}

impl OwnedPixmap {
    fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let bounds = unsafe { fz_pixmap_bbox(self.context, self.pointer) };
        assert!(
            x >= bounds.x0 && x < bounds.x1 && y >= bounds.y0 && y < bounds.y1,
            "pixel ({x}, {y}) should be inside {bounds:?}"
        );
        assert_eq!(
            unsafe { fz_pixmap_components(self.context, self.pointer) },
            4,
            "print bands should contain BGRA pixels"
        );

        let stride = unsafe { fz_pixmap_stride(self.context, self.pointer) } as usize;
        let offset = (y - bounds.y0) as usize * stride + (x - bounds.x0) as usize * 4;
        let samples = unsafe { fz_pixmap_samples(self.context, self.pointer) };
        assert!(!samples.is_null(), "print band should contain samples");
        unsafe {
            [
                *samples.add(offset),
                *samples.add(offset + 1),
                *samples.add(offset + 2),
                *samples.add(offset + 3),
            ]
        }
    }

    fn samples(&self) -> &[u8] {
        let height = unsafe { fz_pixmap_height(self.context, self.pointer) } as usize;
        let stride = unsafe { fz_pixmap_stride(self.context, self.pointer) } as usize;
        let samples = unsafe { fz_pixmap_samples(self.context, self.pointer) };
        assert!(!samples.is_null(), "print band should contain samples");
        unsafe { std::slice::from_raw_parts(samples, height * stride) }
    }
}

impl Drop for OwnedPixmap {
    fn drop(&mut self) {
        unsafe {
            fz_drop_pixmap(self.context, self.pointer);
        }
    }
}

#[test]
fn print_display_list_uses_print_optional_content_visibility() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let print_list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let print_pixmap = document
        .render_band(
            &print_list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            ptr::null_mut(),
        )
        .expect("print display list should render");
    let view_list = document.view_display_list();
    let view_pixmap = document
        .render_band(
            &view_list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            ptr::null_mut(),
        )
        .expect("View display list should render");

    assert_eq!(
        print_pixmap.pixel(25, 75),
        [255, 255, 255, 255],
        "View-only red content should be hidden when printing"
    );
    assert_eq!(
        print_pixmap.pixel(75, 75),
        [255, 0, 0, 255],
        "Print-only blue content should be visible when printing"
    );
    assert_eq!(
        view_pixmap.pixel(25, 75),
        [0, 0, 255, 255],
        "View-only red content should be visible in a View display list"
    );
    assert_eq!(
        view_pixmap.pixel(75, 75),
        [255, 255, 255, 255],
        "Print-only blue content should be hidden in a View display list"
    );
}

#[test]
fn print_display_list_filters_annotations_by_print_flag() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let pixmap = document
        .render_band(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            ptr::null_mut(),
        )
        .expect("print display list should render");

    assert_eq!(
        pixmap.pixel(25, 25),
        [0, 255, 0, 255],
        "annotation with the Print flag should be visible"
    );
    assert_eq!(
        pixmap.pixel(75, 25),
        [255, 255, 255, 255],
        "annotation without the Print flag should be hidden"
    );
}

#[test]
fn print_display_list_includes_printable_widget_appearance() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let pixmap = document
        .render_band(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            ptr::null_mut(),
        )
        .expect("print display list should render");

    assert_eq!(
        pixmap.pixel(50, 50),
        [0, 255, 255, 255],
        "printable widget appearance should be rendered in yellow"
    );
}

#[test]
fn print_band_applies_all_right_angle_rotations_to_asymmetric_content() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let cases = [
        (
            0,
            fz_matrix {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                e: 13.0,
                f: 17.0,
            },
        ),
        (
            90,
            fz_matrix {
                a: 0.0,
                b: 1.0,
                c: -1.0,
                d: 0.0,
                e: 13.0,
                f: 17.0,
            },
        ),
        (
            180,
            fz_matrix {
                a: -1.0,
                b: 0.0,
                c: 0.0,
                d: -1.0,
                e: 13.0,
                f: 17.0,
            },
        ),
        (
            270,
            fz_matrix {
                a: 0.0,
                b: -1.0,
                c: 1.0,
                d: 0.0,
                e: 13.0,
                f: 17.0,
            },
        ),
    ];

    for (degrees, transform) in cases {
        let center_x = (transform.a * 75.0 + transform.c * 75.0 + transform.e) as i32;
        let center_y = (transform.b * 75.0 + transform.d * 75.0 + transform.f) as i32;
        let expected_bounds = fz_irect {
            x0: center_x - 5,
            y0: center_y - 5,
            x1: center_x + 5,
            y1: center_y + 5,
        };
        let pixmap = call_ptr(|error| unsafe {
            mupdf_display_list_to_print_bgra_band(
                document.context,
                list.pointer,
                transform,
                expected_bounds,
                ptr::null_mut(),
                error,
            )
        })
        .map(|pointer| OwnedPixmap {
            context: document.context,
            pointer,
        })
        .unwrap_or_else(|error| panic!("{degrees}-degree print band failed: {error:?}"));
        let actual_bounds = unsafe { fz_pixmap_bbox(document.context, pixmap.pointer) };

        assert_eq!(
            (
                actual_bounds.x0,
                actual_bounds.y0,
                actual_bounds.x1,
                actual_bounds.y1
            ),
            (
                expected_bounds.x0,
                expected_bounds.y0,
                expected_bounds.x1,
                expected_bounds.y1
            ),
            "{degrees}-degree band should preserve its device-space bounds"
        );
        assert_eq!(
            pixmap.pixel(center_x, center_y),
            [255, 0, 0, 255],
            "{degrees}-degree transform should place the asymmetric blue mark in the band"
        );
    }
}

#[test]
fn print_band_preserves_nonzero_bounds_and_opaque_white_background() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let expected = fz_irect {
        x0: 3,
        y0: 53,
        x1: 23,
        y1: 73,
    };
    let pixmap = document
        .render_band(&list, expected, ptr::null_mut())
        .expect("print display list should render");
    let actual = unsafe { fz_pixmap_bbox(document.context, pixmap.pointer) };

    assert_eq!(
        (actual.x0, actual.y0, actual.x1, actual.y1),
        (expected.x0, expected.y0, expected.x1, expected.y1)
    );
    assert_eq!(
        unsafe { fz_pixmap_components(document.context, pixmap.pointer) },
        4
    );
    assert!(
        pixmap.samples().iter().all(|sample| *sample == 0xFF),
        "unpainted BGRA print band should be opaque white"
    );
}

#[test]
fn external_bgrx_print_band_preserves_color_and_white_background() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let bounds = fz_irect {
        x0: 0,
        y0: 0,
        x1: 100,
        y1: 100,
    };
    let stride = 100 * 4;
    let mut samples = vec![0; stride * 100];

    document
        .render_band_into(
            &list,
            bounds,
            PRINT_RASTER_FORMAT_BGRX32,
            &mut samples,
            stride as i32,
            ptr::null_mut(),
        )
        .expect("external BGRX print band should render");

    assert_eq!(bgrx_pixel(&samples, stride, 75, 75), [255, 0, 0, 255]);
    assert_eq!(bgrx_pixel(&samples, stride, 25, 75), [255, 255, 255, 255]);
}

#[test]
fn external_gray_print_band_supports_padded_stride_without_writing_outside_storage() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let bounds = fz_irect {
        x0: 0,
        y0: 50,
        x1: 99,
        y1: 100,
    };
    let stride = 100usize;
    let samples_len = stride * 50;
    let guard_len = 32usize;
    let mut guarded = vec![0xA5; guard_len + samples_len + guard_len];

    document
        .render_band_into(
            &list,
            bounds,
            PRINT_RASTER_FORMAT_GRAY8,
            &mut guarded[guard_len..guard_len + samples_len],
            stride as i32,
            ptr::null_mut(),
        )
        .expect("external Gray8 print band should render");

    assert!(guarded[..guard_len].iter().all(|sample| *sample == 0xA5));
    assert!(guarded[guard_len + samples_len..]
        .iter()
        .all(|sample| *sample == 0xA5));
    let samples = &guarded[guard_len..guard_len + samples_len];
    assert_eq!(gray_pixel(samples, stride, 25, 25), 255);
    assert!(gray_pixel(samples, stride, 75, 25) < 255);
    assert_eq!(samples[stride - 1], 255, "row padding should be cleared");
}

#[test]
fn external_print_band_rejects_short_storage() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let mut samples = vec![0; 399];

    let error = document
        .render_band_into(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 10,
                y1: 10,
            },
            PRINT_RASTER_FORMAT_BGRX32,
            &mut samples,
            40,
            ptr::null_mut(),
        )
        .expect_err("short external storage should be rejected");

    assert_eq!(error.kind, FZ_ERROR_ARGUMENT);
}

#[test]
fn aborted_cookie_rejects_external_print_band() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let cookie = document.new_cookie();
    unsafe {
        mupdf_abort_cookie(cookie.pointer);
    }
    let mut samples = vec![0; 100 * 100 * 4];

    let error = document
        .render_band_into(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            PRINT_RASTER_FORMAT_BGRX32,
            &mut samples,
            400,
            cookie.pointer,
        )
        .expect_err("an aborted external print band should not be accepted");

    assert_eq!(error.kind, FZ_ERROR_ABORT);
}

fn bgrx_pixel(samples: &[u8], stride: usize, x: usize, y: usize) -> [u8; 4] {
    let offset = y * stride + x * 4;
    samples[offset..offset + 4]
        .try_into()
        .expect("BGRX pixel should contain four components")
}

fn gray_pixel(samples: &[u8], stride: usize, x: usize, y: usize) -> u8 {
    samples[y * stride + x]
}

#[test]
fn abort_cookie_interrupts_active_display_list_render_without_returning_partial_pixmap() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open_bytes(long_running_print_pdf());
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("long-running print display list should be created");
    let cookie = document.new_cookie();
    let barrier = Arc::new(Barrier::new(2));
    let cookie_address = cookie.pointer as usize;
    let (render_result, aborted_during_render) = std::thread::scope(|scope| {
        let abort_barrier = Arc::clone(&barrier);
        let abort_thread = scope.spawn(move || {
            abort_barrier.wait();
            abort_after_render_progress(cookie_address)
        });
        barrier.wait();
        let render_result = document.render_band(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            cookie.pointer,
        );
        let aborted_during_render = abort_thread
            .join()
            .expect("abort thread should finish without panicking");
        (render_result, aborted_during_render)
    });

    assert!(
        aborted_during_render,
        "abort thread should observe progress from an active display-list run"
    );
    assert_eq!(unsafe { (*cookie.pointer).abort }, 1);
    let (final_progress, progress_max) = cookie_progress(cookie.pointer);
    assert!(
        final_progress > 0 && (final_progress as usize) < progress_max,
        "aborted run should stop before completing the display list: \
         progress={final_progress}, progress_max={progress_max}"
    );
    let error = render_result.expect_err("an aborted print band should not be returned");
    assert_eq!(error.kind, FZ_ERROR_ABORT);
    assert!(
        error.message.contains("aborted"),
        "unexpected abort error: {}",
        error.message
    );
}

fn abort_after_render_progress(cookie_address: usize) -> bool {
    let cookie = cookie_address as *mut fz_cookie;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (progress, progress_max) = cookie_progress(cookie);
        if progress > 0 && (progress as usize) < progress_max {
            // SAFETY: Incomplete non-zero progress identifies an active
            // fz_run_display_list call, and the cookie remains alive until join.
            unsafe {
                mupdf_abort_cookie(cookie);
            }
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::hint::spin_loop();
        std::thread::yield_now();
    }
}

fn cookie_progress(cookie: *const fz_cookie) -> (i32, usize) {
    // SAFETY: Callers keep the cookie allocation alive. MuPDF documents these
    // fields as its unsynchronized cross-thread progress communication API.
    unsafe {
        (
            ptr::read_volatile(ptr::addr_of!((*cookie).progress)),
            ptr::read_volatile(ptr::addr_of!((*cookie).progress_max)),
        )
    }
}

#[test]
fn aborted_cookie_rejects_partial_print_band() {
    let _lock = CONTEXT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let document = TestDocument::open();
    let list = document
        .print_display_list(ptr::null_mut())
        .expect("print display list should be created");
    let cookie = document.new_cookie();
    unsafe {
        mupdf_abort_cookie(cookie.pointer);
    }

    let error = document
        .render_band(
            &list,
            fz_irect {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 100,
            },
            cookie.pointer,
        )
        .expect_err("an aborted print band should not be returned");
    assert_eq!(error.kind, FZ_ERROR_ABORT);
}

fn call_ptr<T>(call: impl FnOnce(*mut *mut mupdf_error_t) -> *mut T) -> Result<*mut T, MuPdfError> {
    let mut error = ptr::null_mut();
    let pointer = call(&mut error);
    if let Some(error) = ptr::NonNull::new(error) {
        return Err(unsafe { take_error(error.as_ptr()) });
    }
    if pointer.is_null() {
        return Err(MuPdfError {
            kind: -1,
            message: "MuPDF returned null without an error".to_owned(),
        });
    }
    Ok(pointer)
}

fn call_void(call: impl FnOnce(*mut *mut mupdf_error_t)) -> Result<(), MuPdfError> {
    let mut error = ptr::null_mut();
    call(&mut error);
    if let Some(error) = ptr::NonNull::new(error) {
        Err(unsafe { take_error(error.as_ptr()) })
    } else {
        Ok(())
    }
}

unsafe fn take_error(error: *mut mupdf_error_t) -> MuPdfError {
    let kind = unsafe { (*error).type_ };
    let message = unsafe { CStr::from_ptr((*error).message) }
        .to_string_lossy()
        .into_owned();
    unsafe {
        mupdf_drop_error(error);
    }
    MuPdfError { kind, message }
}

fn print_semantics_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n%\x80\x80\x80\x80\n".to_vec();
    let mut offsets = Vec::new();

    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm 11 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /BaseState /ON /Intent /View /Order [5 0 R 6 0 R] >> >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /Properties << /ViewOnly 5 0 R /PrintOnly 6 0 R >> >> /Contents 4 0 R /Annots [7 0 R 9 0 R 12 0 R] >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        &pdf_stream(
            "",
            b"q /OC /ViewOnly BDC 1 0 0 rg 0 0 50 50 re f EMC Q\nq /OC /PrintOnly BDC 0 0 1 rg 50 0 50 50 re f EMC Q\n",
        ),
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /OCG /Name (View only) /Usage << /View << /ViewState /ON >> /Print << /PrintState /OFF >> >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /OCG /Name (Print only) /Usage << /View << /ViewState /OFF >> /Print << /PrintState /ON >> >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Annot /Subtype /Square /P 3 0 R /Rect [0 50 50 100] /F 4 /AP << /N 8 0 R >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        &pdf_stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << >>",
            b"0 1 0 rg 0 0 50 50 re f\n",
        ),
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Annot /Subtype /Square /P 3 0 R /Rect [50 50 100 100] /F 0 /AP << /N 10 0 R >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        &pdf_stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources << >>",
            b"1 0 1 rg 0 0 50 50 re f\n",
        ),
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Fields [12 0 R] /NeedAppearances false >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Annot /Subtype /Widget /P 3 0 R /Rect [40 40 60 60] /F 4 /FT /Tx /T (Printable field) /AP << /N 13 0 R >> >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        &pdf_stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >>",
            b"1 1 0 rg 0 0 20 20 re f\n",
        ),
    );

    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Root 1 0 R /Size 14 >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn long_running_print_pdf() -> Vec<u8> {
    const DRAW_COMMAND_COUNT: usize = 200_000;

    let mut contents = Vec::with_capacity(DRAW_COMMAND_COUNT * 22);
    contents.extend_from_slice(b"0 0 1 rg\n");
    for _ in 0..DRAW_COMMAND_COUNT {
        contents.extend_from_slice(b"0 0 100 100 re f\n");
    }

    let mut pdf = b"%PDF-1.7\n%\x80\x80\x80\x80\n".to_vec();
    let mut offsets = Vec::new();
    push_pdf_object(&mut pdf, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    );
    push_pdf_object(
        &mut pdf,
        &mut offsets,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> /Contents 4 0 R >>",
    );
    push_pdf_object(&mut pdf, &mut offsets, &pdf_stream("", &contents));

    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Root 1 0 R /Size 5 >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn pdf_stream(dictionary: &str, contents: &[u8]) -> Vec<u8> {
    let mut stream =
        format!("<< {dictionary} /Length {} >>\nstream\n", contents.len()).into_bytes();
    stream.extend_from_slice(contents);
    stream.extend_from_slice(b"endstream");
    stream
}

fn push_pdf_object(pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, object: &[u8]) {
    let number = offsets.len() + 1;
    offsets.push(pdf.len());
    pdf.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
    pdf.extend_from_slice(object);
    pdf.extend_from_slice(b"\nendobj\n");
}
