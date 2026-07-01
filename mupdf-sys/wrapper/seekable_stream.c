#include "internal.h"

#define MUPDF_STREAM_ERROR_CAPACITY 512

typedef int (*mupdf_stream_read_fn)(
    void *state,
    unsigned char *buffer,
    size_t max,
    size_t *bytes_read,
    char *error,
    size_t error_len);

typedef int (*mupdf_stream_seek_fn)(
    void *state,
    int64_t offset,
    int whence,
    int64_t *position,
    char *error,
    size_t error_len);

typedef void (*mupdf_stream_drop_fn)(void *state);

typedef struct mupdf_seekable_stream_state
{
    void *user_state;
    mupdf_stream_read_fn read;
    mupdf_stream_seek_fn seek;
    mupdf_stream_drop_fn drop;
    unsigned char *buffer;
    size_t buffer_len;
    char error[MUPDF_STREAM_ERROR_CAPACITY];
} mupdf_seekable_stream_state;

static const char *mupdf_stream_error_message(mupdf_seekable_stream_state *state, const char *fallback)
{
    if (state->error[0])
    {
        return state->error;
    }
    return fallback;
}

static void mupdf_stream_clear_error(mupdf_seekable_stream_state *state)
{
    state->error[0] = '\0';
}

static bool mupdf_stream_copy_error(char *output, size_t output_len, mupdf_seekable_stream_state *state)
{
    if (!output || output_len == 0 || !state || !state->error[0])
    {
        return false;
    }
    output[0] = '\0';
    strncat(output, state->error, output_len - 1);
    return true;
}

static bool mupdf_stream_copy_current_error(char *output, size_t output_len, fz_stream *stream, mupdf_seekable_stream_state *stream_state)
{
    if (stream && stream->state)
    {
        return mupdf_stream_copy_error(output, output_len, stream->state);
    }
    return mupdf_stream_copy_error(output, output_len, stream_state);
}

static int mupdf_seekable_stream_next(fz_context *ctx, fz_stream *stream, size_t max)
{
    mupdf_seekable_stream_state *state = stream->state;
    size_t requested = state->buffer_len;
    size_t bytes_read = 0;

    if (max > 0 && max < requested)
    {
        requested = max;
    }

    mupdf_stream_clear_error(state);
    if (state->read(
            state->user_state,
            state->buffer,
            requested,
            &bytes_read,
            state->error,
            sizeof(state->error)) != 0)
    {
        fz_throw(ctx, FZ_ERROR_SYSTEM, "%s", mupdf_stream_error_message(state, "stream read failed"));
    }
    if (bytes_read == 0)
    {
        return EOF;
    }
    if (bytes_read > requested)
    {
        fz_throw(ctx, FZ_ERROR_GENERIC, "stream read callback returned too many bytes");
    }

    stream->rp = state->buffer;
    stream->wp = state->buffer + bytes_read;
    stream->pos += (int64_t)bytes_read;
    int byte = *stream->rp;
    stream->rp++;
    return byte;
}

static void mupdf_seekable_stream_seek(fz_context *ctx, fz_stream *stream, int64_t offset, int whence)
{
    mupdf_seekable_stream_state *state = stream->state;
    int64_t position = 0;

    mupdf_stream_clear_error(state);
    if (state->seek(
            state->user_state,
            offset,
            whence,
            &position,
            state->error,
            sizeof(state->error)) != 0)
    {
        fz_throw(ctx, FZ_ERROR_SYSTEM, "%s", mupdf_stream_error_message(state, "stream seek failed"));
    }
    if (position < 0)
    {
        fz_throw(ctx, FZ_ERROR_GENERIC, "stream seek callback returned a negative position");
    }

    stream->pos = position;
    stream->rp = state->buffer;
    stream->wp = state->buffer;
    stream->eof = 0;
    stream->error = 0;
}

static void mupdf_seekable_stream_drop(fz_context *ctx, void *state_)
{
    mupdf_seekable_stream_state *state = state_;
    if (!state)
    {
        return;
    }
    if (state->drop && state->user_state)
    {
        state->drop(state->user_state);
    }
    fz_free(ctx, state->buffer);
    fz_free(ctx, state);
}

fz_document *mupdf_open_document_from_seekable_stream(
    fz_context *ctx,
    const char *magic,
    void *user_state,
    mupdf_stream_read_fn read,
    mupdf_stream_seek_fn seek,
    mupdf_stream_drop_fn drop,
    size_t buffer_size,
    mupdf_error_t **errptr)
{
    if (!magic || !user_state || !read || !seek || !drop || buffer_size == 0)
    {
        if (drop && user_state)
        {
            drop(user_state);
        }
        *errptr = mupdf_new_error_from_str("invalid seekable stream arguments");
        return NULL;
    }

    fz_document *doc = NULL;
    fz_stream *stream = NULL;
    mupdf_seekable_stream_state *stream_state = NULL;
    char callback_error[MUPDF_STREAM_ERROR_CAPACITY] = "";
    int stream_owns_state = 0;
    bool has_callback_error = false;
    fz_var(doc);
    fz_var(stream);
    fz_var(stream_state);
    fz_var(stream_owns_state);
    fz_var(has_callback_error);

    fz_try(ctx)
    {
        stream_state = fz_malloc_struct(ctx, mupdf_seekable_stream_state);
        stream_state->user_state = user_state;
        stream_state->read = read;
        stream_state->seek = seek;
        stream_state->drop = drop;
        stream_state->buffer = NULL;
        stream_state->buffer_len = buffer_size;
        mupdf_stream_clear_error(stream_state);
        stream_state->buffer = fz_malloc(ctx, buffer_size);

        stream_owns_state = 1;
        stream = fz_new_stream(ctx, stream_state, mupdf_seekable_stream_next, mupdf_seekable_stream_drop);
        stream->seek = mupdf_seekable_stream_seek;
        stream_state = NULL;

        doc = fz_open_document_with_stream(ctx, magic, stream);
        if (mupdf_stream_copy_current_error(callback_error, sizeof(callback_error), stream, stream_state))
        {
            fz_drop_document(ctx, doc);
            doc = NULL;
            fz_throw(ctx, FZ_ERROR_SYSTEM, "%s", callback_error);
        }
    }
    fz_always(ctx)
    {
        has_callback_error = mupdf_stream_copy_current_error(callback_error, sizeof(callback_error), stream, stream_state);
        fz_drop_stream(ctx, stream);
        if (!stream_owns_state && stream_state)
        {
            mupdf_seekable_stream_drop(ctx, stream_state);
        }
    }
    fz_catch(ctx)
    {
        if (has_callback_error)
        {
            *errptr = mupdf_new_error_from_str(callback_error);
        }
        else
        {
            mupdf_save_error(ctx, errptr);
        }
    }
    return doc;
}
