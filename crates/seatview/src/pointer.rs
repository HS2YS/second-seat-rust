use std::mem::size_of;

use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::{E_FAIL, POINT, TRUE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11Resource, ID3D11ShaderResourceView, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC,
    D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA,
    D3D11_BLEND_ZERO, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutputDuplication, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};

use crate::win_app::note;

const SHADER_CODE: &[u8] = concat!(
    "float4 box:register(b0);Texture2D t:register(t0);",
    "struct V{float4 p:SV_Position;float2 u:T;};",
    "V vs(uint i:SV_VertexID){V v;v.u=float2(i&1,i>>1);",
    "v.p=float4(box.xy+v.u*box.zw,0,1);return v;}",
    "float4 ps(V v):SV_Target{uint w,h;t.GetDimensions(w,h);",
    "return t.Load(int3(v.u*float2(w,h),0));}",
)
.as_bytes();

pub(crate) fn decode_pointer_pixels(
    shape_type: u32,
    width: u32,
    height: u32,
    pitch: u32,
    raw: &[u8],
) -> Option<(u32, u32, Vec<u32>)> {
    let mono = i64::from(shape_type) == i64::from(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0);
    let masked =
        i64::from(shape_type) == i64::from(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0);
    let w = width;
    let h = if mono { height / 2 } else { height };
    let mut px = vec![0u32; (w as usize).checked_mul(h as usize)?];

    for y in 0..h {
        for x in 0..w {
            let out = &mut px[(y * w + x) as usize];
            if mono {
                let and_byte = *raw.get((y * pitch + x / 8) as usize)?;
                let xor_byte = *raw.get(((y + h) * pitch + x / 8) as usize)?;
                let shift = 7 - (x % 8);
                let keep = ((and_byte >> shift) & 1) != 0;
                let flip = ((xor_byte >> shift) & 1) != 0;
                *out = if keep {
                    if flip {
                        0xff00_0000
                    } else {
                        0
                    }
                } else if flip {
                    0xffff_ffff
                } else {
                    0xff00_0000
                };
            } else {
                let off = (y * pitch + x * 4) as usize;
                let bytes: [u8; 4] = raw.get(off..off + 4)?.try_into().ok()?;
                let mut val = u32::from_le_bytes(bytes);
                if masked {
                    val = if (val >> 24) != 0 {
                        if (val & 0x00ff_ffff) != 0 {
                            0xff00_0000
                        } else {
                            0
                        }
                    } else {
                        val | 0xff00_0000
                    };
                }
                *out = val;
            }
        }
    }
    Some((w, h, px))
}

pub(crate) struct Pointer {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    box_buf: ID3D11Buffer,
    blend: ID3D11BlendState,
    shape: Option<ID3D11ShaderResourceView>,
    w: i32,
    h: i32,
    at: POINT,
    visible: bool,
}

impl Pointer {
    fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
        let mut blob = None;
        // SAFETY: `SHADER_CODE`, `entry`, and `target` are valid HLSL and NUL-terminated ASCII.
        unsafe {
            D3DCompile(
                SHADER_CODE.as_ptr().cast(),
                SHADER_CODE.len(),
                None,
                None,
                None,
                entry,
                target,
                0,
                0,
                &mut blob,
                None,
            )?;
        }
        blob.ok_or_else(|| windows::core::Error::from(E_FAIL))
    }

    pub(crate) fn new(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) -> windows::core::Result<Self> {
        let v = Self::compile(s!("vs"), s!("vs_4_0"))?;
        let p = Self::compile(s!("ps"), s!("ps_4_0"))?;

        let mut vs = None;
        let mut ps = None;
        // SAFETY: `v` and `p` are valid compiled shader blobs returned by `D3DCompile`.
        unsafe {
            let v_bytes = std::slice::from_raw_parts(
                v.GetBufferPointer().cast::<u8>(),
                v.GetBufferSize(),
            );
            dev.CreateVertexShader(v_bytes, None, Some(&mut vs))?;

            let p_bytes = std::slice::from_raw_parts(
                p.GetBufferPointer().cast::<u8>(),
                p.GetBufferSize(),
            );
            dev.CreatePixelShader(p_bytes, None, Some(&mut ps))?;
        }

        let bd = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0,
            ..Default::default()
        };
        let mut box_buf = None;
        // SAFETY: `bd` describes a 16-byte default constant buffer.
        unsafe { dev.CreateBuffer(&bd, None, Some(&mut box_buf))? };

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: TRUE,
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ZERO,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend = None;
        // SAFETY: `blend_desc` is a valid `D3D11_BLEND_DESC`.
        unsafe { dev.CreateBlendState(&blend_desc, Some(&mut blend))? };

        Ok(Self {
            dev: dev.clone(),
            ctx: ctx.clone(),
            vs: vs.ok_or_else(|| windows::core::Error::from(E_FAIL))?,
            ps: ps.ok_or_else(|| windows::core::Error::from(E_FAIL))?,
            box_buf: box_buf.ok_or_else(|| windows::core::Error::from(E_FAIL))?,
            blend: blend.ok_or_else(|| windows::core::Error::from(E_FAIL))?,
            shape: None,
            w: 0,
            h: 0,
            at: POINT::default(),
            visible: false,
        })
    }

    fn reshape(
        &mut self,
        raw: &[u8],
        info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    ) -> windows::core::Result<()> {
        let Some((w, h, px)) =
            decode_pointer_pixels(info.Type, info.Width, info.Height, info.Pitch, raw)
        else {
            return Err(windows::core::Error::from(E_FAIL));
        };
        self.w = w as i32;
        self.h = h as i32;

        let td = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: px.as_ptr().cast(),
            SysMemPitch: w * size_of::<u32>() as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: `px` remains alive for `CreateTexture2D` and has at least `w * h * 4` bytes.
        unsafe { self.dev.CreateTexture2D(&td, Some(&data), Some(&mut tex))? };
        let tex = tex.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let res: ID3D11Resource = tex.cast()?;
        self.shape = None;
        // SAFETY: `res` is a valid shader-resource texture2D.
        unsafe {
            self.dev
                .CreateShaderResourceView(&res, None, Some(&mut self.shape))?;
        }
        Ok(())
    }

    pub(crate) fn follow(
        &mut self,
        dup: &IDXGIOutputDuplication,
        info: &DXGI_OUTDUPL_FRAME_INFO,
    ) -> windows::core::Result<()> {
        if info.LastMouseUpdateTime != 0 {
            self.visible = info.PointerPosition.Visible.as_bool();
            if self.visible {
                self.at = info.PointerPosition.Position;
            }
        }
        if info.PointerShapeBufferSize == 0 {
            return Ok(());
        }
        let mut raw = vec![0u8; info.PointerShapeBufferSize as usize];
        let mut need = 0u32;
        let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        // SAFETY: `raw` is sized to `info.PointerShapeBufferSize`.
        unsafe {
            dup.GetFramePointerShape(
                raw.len() as u32,
                raw.as_mut_ptr().cast(),
                &mut need,
                &mut shape_info,
            )?;
        }
        self.reshape(&raw, &shape_info)?;
        note(&format!(
            "pointer {}x{} type {}",
            self.w, self.h, shape_info.Type
        ));
        Ok(())
    }

    pub(crate) fn draw(&self, to: &ID3D11RenderTargetView, width: f32, height: f32) {
        if !self.visible {
            return;
        }
        let Some(shape) = &self.shape else {
            return;
        };
        let b: [f32; 4] = [
            self.at.x as f32 / width * 2.0 - 1.0,
            1.0 - self.at.y as f32 / height * 2.0,
            self.w as f32 / width * 2.0,
            -(self.h as f32) / height * 2.0,
        ];
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width,
            Height: height,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // SAFETY: D3D11 immediate context calls on valid shaders, buffers, SRV, blend state, and
        // render target view belonging to `self.dev`.
        unsafe {
            self.ctx
                .UpdateSubresource(&self.box_buf, 0, None, b.as_ptr().cast(), 0, 0);
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx
                .VSSetConstantBuffers(0, Some(&[Some(self.box_buf.clone())]));
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx
                .PSSetShaderResources(0, Some(&[Some(shape.clone())]));
            self.ctx.OMSetBlendState(&self.blend, None, u32::MAX);
            self.ctx
                .OMSetRenderTargets(Some(&[Some(to.clone())]), None);
            self.ctx.Draw(4, 0);
            self.ctx.OMSetRenderTargets(Some(&[None]), None);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn decodes_monochrome_and_masked_color_cursors() {
        // 2x1 monochrome cursor: top row = AND mask, bottom row = XOR mask.
        // Pixel (0,0): keep=1, flip=0 -> 0 (transparent)
        // Pixel (1,0): keep=0, flip=1 -> 0xffffffff (white)
        let raw_mono = [0b1000_0000u8, 0b0100_0000u8];
        let (w, h, px) = decode_pointer_pixels(
            i64::from(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0) as u32,
            2,
            2,
            1,
            &raw_mono,
        )
        .unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(px, vec![0x0000_0000, 0xffff_ffff]);

        // 3x1 masked color cursor:
        // alpha!=0 & color!=0 -> 0xff000000
        // alpha!=0 & color==0 -> 0
        // alpha==0 -> color | 0xff000000
        let mut raw_masked = Vec::new();
        raw_masked.extend_from_slice(&0x0112_3456u32.to_le_bytes());
        raw_masked.extend_from_slice(&0x0100_0000u32.to_le_bytes());
        raw_masked.extend_from_slice(&0x0011_2233u32.to_le_bytes());
        let (w2, h2, px2) = decode_pointer_pixels(
            i64::from(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0) as u32,
            3,
            1,
            12,
            &raw_masked,
        )
        .unwrap();
        assert_eq!((w2, h2), (3, 1));
        assert_eq!(px2, vec![0xff00_0000, 0x0000_0000, 0xff11_2233]);
    }
}
