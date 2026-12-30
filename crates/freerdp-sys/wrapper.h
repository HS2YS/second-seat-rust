#include <freerdp/freerdp.h>
#include <freerdp/client.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/gdi/gfx.h>
#include <freerdp/channels/rdpgfx.h>
#include <freerdp/client/rdpgfx.h>
#include <freerdp/event.h>
#include <freerdp/input.h>
#include <freerdp/codec/color.h>

static const UINT32 SEAT_PIXEL_FORMAT_BGRX32 = PIXEL_FORMAT_BGRX32;
