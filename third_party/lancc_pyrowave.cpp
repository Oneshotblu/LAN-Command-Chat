// A small C ABI over PyroWave (https://github.com/Themaister/pyrowave, MIT) for LAN Command Chat.
//
// Built into lancc_pyrowave.dll by third_party/CMakeLists.txt; src/pyrowave.rs loads it at run time.
// Only plain C types cross the boundary (no Vulkan types, no C++ exceptions). Pictures go in and
// come out as NV12 (a Y plane and an interleaved CbCr plane), the layout the app already has.
//
// Every function takes one global lock: Granite's Vulkan device isn't meant to be driven from two
// threads at once, and a host and a viewer in the same process (the tests) must not collide.
// Functions return 0 on success or a negative pyrowave_result (-5 = no usable Vulkan device).

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <vector>

#include "volk.h" // the Vulkan headers, which pyrowave.h expects to come first
#include "pyrowave.h"

#if defined(_WIN32)
#define LPW_API extern "C" __declspec(dllexport)
#else
#define LPW_API extern "C" __attribute__((visibility("default")))
#endif

namespace
{
std::mutex g_lock;
pyrowave_device g_device = nullptr;
int g_users = 0;

// The one device is shared by every encoder and decoder and destroyed with the last of them,
// so an idle app doesn't keep a Vulkan device alive. Caller holds g_lock.
pyrowave_result acquire_device(pyrowave_device *out)
{
	if (!g_device)
	{
		pyrowave_device dev = nullptr;
		pyrowave_result r = pyrowave_create_default_device(&dev);
		if (r != PYROWAVE_SUCCESS)
			return r;
		g_device = dev;
	}
	g_users++;
	*out = g_device;
	return PYROWAVE_SUCCESS;
}

void release_device()
{
	if (g_users > 0 && --g_users == 0)
	{
		pyrowave_device_destroy(g_device);
		g_device = nullptr;
	}
}

// PyroWave wants an even size (4:2:0) and a few blocks' worth of pixels.
bool size_ok(int w, int h)
{
	return w >= 16 && h >= 16 && (w & 1) == 0 && (h & 1) == 0;
}

struct Encoder
{
	pyrowave_encoder enc = nullptr;
	int w = 0, h = 0;
	std::vector<uint8_t> out;
};

struct Decoder
{
	pyrowave_decoder dec = nullptr;
	int w = 0, h = 0;
	std::vector<uint8_t> cb, cr;
};
} // namespace

// 0 = a Vulkan device can be created here (and was destroyed again), else a negative code.
LPW_API int lpw_probe(void)
{
	std::lock_guard<std::mutex> guard(g_lock);
	pyrowave_device dev = nullptr;
	pyrowave_result r = acquire_device(&dev);
	if (r != PYROWAVE_SUCCESS)
		return r;
	release_device();
	return 0;
}

LPW_API void *lpw_enc_new(int w, int h, int *err)
{
	std::lock_guard<std::mutex> guard(g_lock);
	if (!size_ok(w, h))
	{
		*err = PYROWAVE_ERROR_INVALID_ARGUMENT;
		return nullptr;
	}
	pyrowave_device dev = nullptr;
	pyrowave_result r = acquire_device(&dev);
	if (r != PYROWAVE_SUCCESS)
	{
		*err = r;
		return nullptr;
	}
	auto *e = new Encoder;
	pyrowave_encoder_create_info info = {};
	info.device = dev;
	info.width = w;
	info.height = h;
	info.chroma = PYROWAVE_CHROMA_SUBSAMPLING_420;
	r = pyrowave_encoder_create(&info, &e->enc);
	if (r != PYROWAVE_SUCCESS)
	{
		delete e;
		release_device();
		*err = r;
		return nullptr;
	}
	e->w = w;
	e->h = h;
	return e;
}

// Encode one NV12 picture into at most `budget` bytes. On success `*out` points to the stream
// (valid until the next call on this encoder) and `*out_len` is its length.
LPW_API int lpw_enc_encode(void *p, const uint8_t *y, size_t y_stride, const uint8_t *uv, size_t uv_stride, size_t budget,
                           const uint8_t **out, size_t *out_len)
{
	std::lock_guard<std::mutex> guard(g_lock);
	auto *e = static_cast<Encoder *>(p);
	if (!e || !y || !uv || budget == 0)
		return PYROWAVE_ERROR_INVALID_ARGUMENT;

	pyrowave_cpu_buffer b = {};
	b.format = PYROWAVE_CPU_BUFFER_FORMAT_NV12;
	b.width = e->w;
	b.height = e->h;
	b.data[0] = const_cast<uint8_t *>(y);
	b.data[1] = const_cast<uint8_t *>(uv);
	b.row_stride_in_bytes[0] = y_stride;
	b.row_stride_in_bytes[1] = uv_stride;
	b.plane_size_in_bytes[0] = y_stride * size_t(e->h);
	b.plane_size_in_bytes[1] = uv_stride * size_t(e->h / 2);
	const pyrowave_rate_control rate = { budget };

	pyrowave_result r = pyrowave_encoder_encode_cpu(e->enc, &b, &rate);
	if (r != PYROWAVE_SUCCESS)
		return r;

	// The stream can't be longer than the buffer the GPU filled (+ the frame header).
	const void *raw = nullptr, *meta = nullptr;
	size_t raw_size = 0, meta_size = 0;
	r = pyrowave_encoder_get_mapped_raw_bitstream(e->enc, &raw, &raw_size, &meta, &meta_size);
	if (r != PYROWAVE_SUCCESS)
		return r;
	e->out.resize(raw_size + 256);

	// One packet holds the whole picture (the LAN link is TCP, nothing is lost or reordered).
	pyrowave_packet packet = {};
	size_t packets = 0;
	r = pyrowave_encoder_packetize(e->enc, &packet, SIZE_MAX / 2, &packets, e->out.data(), e->out.size());
	if (r != PYROWAVE_SUCCESS)
		return r;
	if (packets != 1 || packet.offset + packet.size > e->out.size())
		return PYROWAVE_ERROR_GENERIC;
	*out = e->out.data() + packet.offset;
	*out_len = packet.size;
	return 0;
}

LPW_API void lpw_enc_free(void *p)
{
	std::lock_guard<std::mutex> guard(g_lock);
	auto *e = static_cast<Encoder *>(p);
	if (!e)
		return;
	pyrowave_encoder_destroy(e->enc);
	delete e;
	release_device();
}

LPW_API void *lpw_dec_new(int w, int h, int *err)
{
	std::lock_guard<std::mutex> guard(g_lock);
	if (!size_ok(w, h))
	{
		*err = PYROWAVE_ERROR_INVALID_ARGUMENT;
		return nullptr;
	}
	pyrowave_device dev = nullptr;
	pyrowave_result r = acquire_device(&dev);
	if (r != PYROWAVE_SUCCESS)
	{
		*err = r;
		return nullptr;
	}
	auto *d = new Decoder;
	pyrowave_decoder_create_info info = {};
	info.device = dev;
	info.width = w;
	info.height = h;
	info.chroma = PYROWAVE_CHROMA_SUBSAMPLING_420;
	info.fragment_path = false;
	r = pyrowave_decoder_create(&info, &d->dec);
	if (r != PYROWAVE_SUCCESS)
	{
		delete d;
		release_device();
		*err = r;
		return nullptr;
	}
	d->w = w;
	d->h = h;
	d->cb.resize(size_t(w / 2) * size_t(h / 2));
	d->cr.resize(size_t(w / 2) * size_t(h / 2));
	return d;
}

// Decode one picture into `y` (w*h bytes at `y_stride`) and `uv` (interleaved CbCr, h/2 rows at `uv_stride`).
LPW_API int lpw_dec_decode(void *p, const uint8_t *data, size_t len, uint8_t *y, size_t y_stride, uint8_t *uv, size_t uv_stride)
{
	std::lock_guard<std::mutex> guard(g_lock);
	auto *d = static_cast<Decoder *>(p);
	if (!d || !data || !len || !y || !uv)
		return PYROWAVE_ERROR_INVALID_ARGUMENT;

	pyrowave_decoder_clear(d->dec);
	pyrowave_result r = pyrowave_decoder_push_packet(d->dec, data, len);
	if (r != PYROWAVE_SUCCESS)
		return r;
	if (!pyrowave_decoder_decode_is_ready(d->dec, false))
		return PYROWAVE_ERROR_GENERIC; // the picture is incomplete

	const size_t cw = size_t(d->w / 2), ch = size_t(d->h / 2);
	pyrowave_cpu_buffer b = {};
	b.format = PYROWAVE_CPU_BUFFER_FORMAT_YUV420P;
	b.width = d->w;
	b.height = d->h;
	b.data[0] = y;
	b.data[1] = d->cb.data();
	b.data[2] = d->cr.data();
	b.row_stride_in_bytes[0] = y_stride;
	b.row_stride_in_bytes[1] = cw;
	b.row_stride_in_bytes[2] = cw;
	b.plane_size_in_bytes[0] = y_stride * size_t(d->h);
	b.plane_size_in_bytes[1] = cw * ch;
	b.plane_size_in_bytes[2] = cw * ch;
	r = pyrowave_decoder_decode_cpu_buffer_synchronous(d->dec, &b);
	if (r != PYROWAVE_SUCCESS)
		return r;

	for (size_t row = 0; row < ch; row++)
	{
		uint8_t *dst = uv + row * uv_stride;
		const uint8_t *cb = d->cb.data() + row * cw;
		const uint8_t *cr = d->cr.data() + row * cw;
		for (size_t x = 0; x < cw; x++)
		{
			dst[2 * x] = cb[x];
			dst[2 * x + 1] = cr[x];
		}
	}
	return 0;
}

LPW_API void lpw_dec_free(void *p)
{
	std::lock_guard<std::mutex> guard(g_lock);
	auto *d = static_cast<Decoder *>(p);
	if (!d)
		return;
	pyrowave_decoder_destroy(d->dec);
	delete d;
	release_device();
}
