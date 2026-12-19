//! Floating glass inspector pill for DDS textures with mipmaps, texture arrays,
//! and cube maps (including a compact face selector cube-net).

use crate::dds_loader::{CUBE_FACE_LABELS, DdsInfo};
use crate::util::Callback;
use gtk4::prelude::*;
use gtk4::{Box, Button, Grid, Label, Orientation};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
pub struct DdsBar {
    container: Box,
    format_lbl: Label,
    layer_box: Box,
    layer_lbl: Label,
    mip_box: Box,
    mip_lbl: Label,
    cube_grid: Grid,
    face_buttons: Rc<RefCell<Vec<Button>>>,

    info: Rc<RefCell<Option<DdsInfo>>>,
    layer: Rc<Cell<u32>>,
    face: Rc<Cell<u32>>,
    mip: Rc<Cell<u32>>,
    on_select: Callback<dyn Fn(u32, u32, u32)>,
}

impl DdsBar {
    pub fn new() -> Self {
        let container = Box::new(Orientation::Horizontal, 8);
        container.add_css_class("media-pill");
        container.set_halign(gtk4::Align::Center);
        container.set_valign(gtk4::Align::Center);
        container.set_margin_bottom(6);
        container.set_visible(false);

        let format_lbl = Label::new(Some("DDS"));
        format_lbl.add_css_class("dds-format-badge");
        format_lbl.set_valign(gtk4::Align::Center);
        container.append(&format_lbl);

        // Layer controls
        let layer_box = Box::new(Orientation::Horizontal, 2);
        let btn_layer_prev = Button::from_icon_name("go-previous-symbolic");
        btn_layer_prev.set_has_frame(false);
        btn_layer_prev.add_css_class("media-pill-btn");
        let layer_lbl = Label::new(Some("Layer 1/1"));
        layer_lbl.add_css_class("media-time-label");
        let btn_layer_next = Button::from_icon_name("go-next-symbolic");
        btn_layer_next.set_has_frame(false);
        btn_layer_next.add_css_class("media-pill-btn");
        layer_box.append(&btn_layer_prev);
        layer_box.append(&layer_lbl);
        layer_box.append(&btn_layer_next);
        container.append(&layer_box);

        // Mini cube-net (4x3 grid: +Y top, -X/+Z/+X/-Z middle, -Y bottom)
        let cube_grid = Grid::new();
        cube_grid.set_row_spacing(2);
        cube_grid.set_column_spacing(2);
        let face_positions: [(usize, i32, i32); 6] = [
            (2, 1, 0), // +Y
            (1, 0, 1), // -X
            (4, 1, 1), // +Z
            (0, 2, 1), // +X
            (5, 3, 1), // -Z
            (3, 1, 2), // -Y
        ];
        let mut face_btns = vec![Button::new(); 6];
        let info: Rc<RefCell<Option<DdsInfo>>> = Rc::new(RefCell::new(None));
        let layer = Rc::new(Cell::new(0u32));
        let face = Rc::new(Cell::new(0u32));
        let mip = Rc::new(Cell::new(0u32));
        let on_select: Callback<dyn Fn(u32, u32, u32)> = Rc::new(RefCell::new(None));
        let face_buttons: Rc<RefCell<Vec<Button>>> = Rc::new(RefCell::new(Vec::new()));

        for (face_idx, col, row) in face_positions {
            let btn = Button::with_label(CUBE_FACE_LABELS[face_idx]);
            btn.set_has_frame(false);
            btn.add_css_class("dds-face-btn");
            let f_cell = face.clone();
            let l_cell = layer.clone();
            let m_cell = mip.clone();
            let cb = on_select.clone();
            let fb = face_buttons.clone();
            btn.connect_clicked(move |_| {
                f_cell.set(face_idx as u32);
                for (idx, b) in fb.borrow().iter().enumerate() {
                    if idx == face_idx {
                        b.add_css_class("active-highlight");
                    } else {
                        b.remove_css_class("active-highlight");
                    }
                }
                if let Some(ref f) = *cb.borrow() {
                    f(l_cell.get(), f_cell.get(), m_cell.get());
                }
            });
            cube_grid.attach(&btn, col, row, 1, 1);
            face_btns[face_idx] = btn;
        }
        *face_buttons.borrow_mut() = face_btns;
        container.append(&cube_grid);

        // Mipmap controls
        let mip_box = Box::new(Orientation::Horizontal, 2);
        let btn_mip_prev = Button::from_icon_name("go-previous-symbolic");
        btn_mip_prev.set_has_frame(false);
        btn_mip_prev.add_css_class("media-pill-btn");
        let mip_lbl = Label::new(Some("Mip 0/1"));
        mip_lbl.add_css_class("media-time-label");
        let btn_mip_next = Button::from_icon_name("go-next-symbolic");
        btn_mip_next.set_has_frame(false);
        btn_mip_next.add_css_class("media-pill-btn");
        mip_box.append(&btn_mip_prev);
        mip_box.append(&mip_lbl);
        mip_box.append(&btn_mip_next);
        container.append(&mip_box);

        let update_layer = |delta: i32,
                            info: &Rc<RefCell<Option<DdsInfo>>>,
                            l: &Rc<Cell<u32>>,
                            f: &Rc<Cell<u32>>,
                            m: &Rc<Cell<u32>>,
                            lbl: &Label,
                            cb: &Callback<dyn Fn(u32, u32, u32)>| {
            let max_l = info.borrow().as_ref().map_or(1, |i| i.array_size.max(1));
            let next = ((l.get() as i32 + delta).clamp(0, max_l as i32 - 1)) as u32;
            if next != l.get() {
                l.set(next);
                lbl.set_text(&format!("Layer {}/{}", next + 1, max_l));
                if let Some(ref func) = *cb.borrow() {
                    func(next, f.get(), m.get());
                }
            }
        };

        let i1 = info.clone();
        let l1 = layer.clone();
        let f1 = face.clone();
        let m1 = mip.clone();
        let lbl1 = layer_lbl.clone();
        let cb1 = on_select.clone();
        btn_layer_prev.connect_clicked(move |_| update_layer(-1, &i1, &l1, &f1, &m1, &lbl1, &cb1));
        let i2 = info.clone();
        let l2 = layer.clone();
        let f2 = face.clone();
        let m2 = mip.clone();
        let lbl2 = layer_lbl.clone();
        let cb2 = on_select.clone();
        btn_layer_next.connect_clicked(move |_| update_layer(1, &i2, &l2, &f2, &m2, &lbl2, &cb2));

        let update_mip = |delta: i32,
                          info: &Rc<RefCell<Option<DdsInfo>>>,
                          l: &Rc<Cell<u32>>,
                          f: &Rc<Cell<u32>>,
                          m: &Rc<Cell<u32>>,
                          lbl: &Label,
                          cb: &Callback<dyn Fn(u32, u32, u32)>| {
            let (max_m, dims) = {
                let borrow = info.borrow();
                if let Some(i) = borrow.as_ref() {
                    let next =
                        ((m.get() as i32 + delta).clamp(0, i.mip_count.max(1) as i32 - 1)) as u32;
                    (i.mip_count.max(1), (next, i.mip_dimensions(next)))
                } else {
                    return;
                }
            };
            let (next, (mw, mh)) = dims;
            if next != m.get() {
                m.set(next);
                lbl.set_text(&format!("Mip {}/{} ({mw}×{mh})", next, max_m - 1));
                if let Some(ref func) = *cb.borrow() {
                    func(l.get(), f.get(), next);
                }
            }
        };

        let i3 = info.clone();
        let l3 = layer.clone();
        let f3 = face.clone();
        let m3 = mip.clone();
        let lbl3 = mip_lbl.clone();
        let cb3 = on_select.clone();
        btn_mip_prev.connect_clicked(move |_| update_mip(-1, &i3, &l3, &f3, &m3, &lbl3, &cb3));
        let i4 = info.clone();
        let l4 = layer.clone();
        let f4 = face.clone();
        let m4 = mip.clone();
        let lbl4 = mip_lbl.clone();
        let cb4 = on_select.clone();
        btn_mip_next.connect_clicked(move |_| update_mip(1, &i4, &l4, &f4, &m4, &lbl4, &cb4));

        Self {
            container,
            format_lbl,
            layer_box,
            layer_lbl,
            mip_box,
            mip_lbl,
            cube_grid,
            face_buttons,
            info,
            layer,
            face,
            mip,
            on_select,
        }
    }

    pub fn widget(&self) -> &Box {
        &self.container
    }

    pub fn configure(&self, dds: &DdsInfo) {
        if !dds.has_subresources() {
            self.container.set_visible(false);
            *self.info.borrow_mut() = None;
            return;
        }
        *self.info.borrow_mut() = Some(dds.clone());
        self.layer.set(0);
        self.face.set(0);
        self.mip.set(0);
        self.format_lbl.set_text(&dds.format_name);

        self.layer_box.set_visible(dds.array_size > 1);
        self.layer_lbl
            .set_text(&format!("Layer 1/{}", dds.array_size));

        self.cube_grid.set_visible(dds.is_cubemap);
        for (idx, b) in self.face_buttons.borrow().iter().enumerate() {
            b.set_sensitive((idx as u32) < dds.faces_per_item);
            if idx == 0 {
                b.add_css_class("active-highlight");
            } else {
                b.remove_css_class("active-highlight");
            }
        }

        self.mip_box.set_visible(dds.mip_count > 1);
        let (mw, mh) = dds.mip_dimensions(0);
        self.mip_lbl.set_text(&format!(
            "Mip 0/{} ({mw}×{mh})",
            dds.mip_count.saturating_sub(1)
        ));
        self.container.set_visible(true);
    }

    pub fn hide(&self) {
        self.container.set_visible(false);
        *self.info.borrow_mut() = None;
    }

    pub fn connect_select<F: Fn(u32, u32, u32) + 'static>(&self, f: F) {
        *self.on_select.borrow_mut() = Some(std::boxed::Box::new(f));
    }
}
