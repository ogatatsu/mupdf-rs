#include "internal.h"

/* DisplayList */
fz_display_list *mupdf_new_display_list(fz_context *ctx, fz_rect mediabox, mupdf_error_t **errptr)
{
    TRY_CATCH(fz_display_list*, NULL, fz_new_display_list(ctx, mediabox));
}

fz_pixmap *mupdf_display_list_to_pixmap(fz_context *ctx, fz_display_list *list, fz_matrix ctm, fz_colorspace *cs, bool alpha, mupdf_error_t **errptr)
{
    TRY_CATCH(fz_pixmap*, NULL, fz_new_pixmap_from_display_list(ctx, list, ctm, cs, alpha));
}

fz_pixmap *mupdf_display_list_to_print_bgra_band(fz_context *ctx, fz_display_list *list, fz_matrix ctm, fz_irect band_bbox, fz_cookie *cookie, mupdf_error_t **errptr)
{
    fz_pixmap *pixmap = NULL;
    fz_device *device = NULL;
    fz_var(pixmap);
    fz_var(device);
    fz_try(ctx)
    {
        if (fz_is_empty_irect(band_bbox))
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print band must not be empty");

        pixmap = fz_new_pixmap_with_bbox(ctx, fz_device_bgr(ctx), band_bbox, NULL, 1);
        fz_clear_pixmap_with_value(ctx, pixmap, 0xFF);
        device = fz_new_draw_device_with_bbox(ctx, fz_identity, pixmap, &band_bbox);
        fz_run_display_list(ctx, list, device, ctm, fz_rect_from_irect(band_bbox), cookie);
        fz_close_device(ctx, device);
        if (cookie && cookie->abort)
            fz_throw(ctx, FZ_ERROR_ABORT, "print band rendering aborted");
    }
    fz_always(ctx)
    {
        fz_drop_device(ctx, device);
    }
    fz_catch(ctx)
    {
        fz_drop_pixmap(ctx, pixmap);
        pixmap = NULL;
        mupdf_save_error(ctx, errptr);
    }
    return pixmap;
}

typedef enum mupdf_print_raster_format
{
    mupdf_print_raster_format_bgrx32 = 0,
    mupdf_print_raster_format_gray8 = 1
} mupdf_print_raster_format;

void mupdf_display_list_render_print_band_into(fz_context *ctx, fz_display_list *list, fz_matrix ctm, fz_irect band_bbox, mupdf_print_raster_format raster_format, unsigned char *samples, size_t samples_len, int stride, fz_cookie *cookie, mupdf_error_t **errptr)
{
    fz_pixmap *pixmap = NULL;
    fz_device *device = NULL;
    fz_colorspace *colorspace = NULL;
    int alpha = 0;
    int components = 0;
    int width;
    int height;
    size_t required_len;
    fz_var(pixmap);
    fz_var(device);
    fz_try(ctx)
    {
        if (list == NULL)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print display list must not be null");
        if (samples == NULL)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print band samples must not be null");
        if (fz_is_empty_irect(band_bbox))
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print band must not be empty");

        width = fz_irect_width(band_bbox);
        height = fz_irect_height(band_bbox);
        switch (raster_format)
        {
        case mupdf_print_raster_format_bgrx32:
            colorspace = fz_device_bgr(ctx);
            alpha = 1;
            components = 4;
            break;
        case mupdf_print_raster_format_gray8:
            colorspace = fz_device_gray(ctx);
            alpha = 0;
            components = 1;
            break;
        default:
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "unsupported print raster format %d", raster_format);
        }
        if (width > INT_MAX / components || stride < width * components)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print band stride is too small");
        if ((size_t)stride > SIZE_MAX / (size_t)height)
            fz_throw(ctx, FZ_ERROR_LIMIT, "print band storage is too large");
        required_len = (size_t)stride * (size_t)height;
        if (samples_len < required_len)
            fz_throw(ctx, FZ_ERROR_ARGUMENT, "print band storage is too small");

        memset(samples, 0xFF, required_len);
        pixmap = fz_new_pixmap_with_data(ctx, colorspace, width, height, NULL, alpha, stride, samples);
        pixmap->x = band_bbox.x0;
        pixmap->y = band_bbox.y0;
        fz_clear_pixmap_with_value(ctx, pixmap, 0xFF);
        device = fz_new_draw_device_with_bbox(ctx, fz_identity, pixmap, &band_bbox);
        fz_run_display_list(ctx, list, device, ctm, fz_rect_from_irect(band_bbox), cookie);
        fz_close_device(ctx, device);
        if (cookie && cookie->abort)
            fz_throw(ctx, FZ_ERROR_ABORT, "print band rendering aborted");
    }
    fz_always(ctx)
    {
        fz_drop_device(ctx, device);
        fz_drop_pixmap(ctx, pixmap);
    }
    fz_catch(ctx)
    {
        mupdf_save_error(ctx, errptr);
    }
}

fz_buffer *mupdf_display_list_to_svg(fz_context *ctx, fz_display_list *list, fz_matrix ctm, fz_cookie *cookie, mupdf_error_t **errptr)
{
    fz_device *dev = NULL;
    fz_buffer *buf = NULL;
    fz_output *out = NULL;
    fz_var(out);
    fz_var(dev);
    fz_var(buf);
    fz_try(ctx)
    {
        fz_rect mediabox = fz_bound_display_list(ctx, list);
        fz_rect tbounds = fz_transform_rect(mediabox, ctm);
        buf = fz_new_buffer(ctx, 1024);
        out = fz_new_output_with_buffer(ctx, buf);
        dev = fz_new_svg_device(ctx, out, tbounds.x1 - tbounds.x0, tbounds.y1 - tbounds.y0, FZ_SVG_TEXT_AS_PATH, 1);
        fz_run_display_list(ctx, list, dev, ctm, tbounds, cookie);
        fz_close_device(ctx, dev);
    }
    fz_always(ctx)
    {
        fz_drop_device(ctx, dev);
        fz_drop_output(ctx, out);
    }
    fz_catch(ctx)
    {
        fz_drop_buffer(ctx, buf);
        buf = NULL;
        mupdf_save_error(ctx, errptr);
    }
    return buf;
}

fz_stext_page *mupdf_display_list_to_text_page(fz_context *ctx, fz_display_list *list, int flags, mupdf_error_t **errptr)
{
    fz_stext_page *text_page = NULL;
    fz_stext_options opts = {0};
    opts.flags = flags;
    fz_var(text_page);
    fz_try(ctx)
    {
        text_page = fz_new_stext_page_from_display_list(ctx, list, &opts);
    }
    fz_catch(ctx)
    {
        mupdf_save_error(ctx, errptr);
    }
    return text_page;
}

void mupdf_display_list_run(fz_context *ctx, fz_display_list *list, fz_device *device, fz_matrix ctm, fz_rect area, fz_cookie *cookie, mupdf_error_t **errptr)
{
    TRY_CATCH_VOID(fz_run_display_list(ctx, list, device, ctm, area, cookie));
}

fz_quad *mupdf_search_display_list(fz_context *ctx, fz_display_list *list, const char *needle, const int hit_max, int *hit_count, mupdf_error_t **errptr)
{
    fz_quad *result = NULL;
    fz_var(result);
    fz_try(ctx)
    {
        result = fz_calloc(ctx, hit_max, sizeof(fz_quad));
    }
    fz_catch(ctx)
    {
        mupdf_save_error(ctx, errptr);
    }
    if (result == NULL) {
        return NULL;
    }
    fz_try(ctx)
    {
        *hit_count = fz_search_display_list(ctx, list, needle, NULL, result, hit_max);
    }
    fz_catch(ctx)
    {
        fz_free(ctx, result);
        result = NULL;
        mupdf_save_error(ctx, errptr);
    }
    return result;
}
