//! UIKit text services for GPUI-rendered editors.
//!
//! The UITextInput adapter and its native range types are adapted from
//! gpui-pre-ios 0.3.14 (Zed revision f126950f9d3b62666f97437ae5d4ccac2272c4db),
//! used under the Apache License, Version 2.0.

use super::window::InputCallback;
use crate::KeyboardType;
use gpui::{
    px, Autocapitalize, ClipboardItem, KeyDownEvent, Keystroke, Modifiers, PlatformInput,
    PlatformInputHandler, TextInputAction, TextInputConfiguration, TextInputStateChange,
};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSComparisonResult, NSCopying,
    NSDictionary, NSObject, NSObjectNSDelayedPerforming, NSObjectProtocol, NSRange, NSString,
};
use objc2_ui_kit::{
    NSWritingDirection, UIDictationPhrase, UIEvent, UIKeyInput, UIKeyboardType, UIPasteboard,
    UIResponderStandardEditActions, UIReturnKeyType, UITextAutocapitalizationType,
    UITextAutocorrectionType, UITextInlinePredictionType, UITextInput, UITextInputDelegate,
    UITextInputStringTokenizer, UITextInputTokenizer, UITextInputTraits, UITextInteraction,
    UITextInteractionDelegate, UITextInteractionMode, UITextLayoutDirection, UITextPosition,
    UITextRange, UITextSelectionRect, UITextSpellCheckingType, UITextStorageDirection, UIView,
    UIViewAutoresizing,
};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::{Rc, Weak as RcWeak},
};

struct TextPositionIvars {
    offset: usize,
    session: Rc<()>,
}

define_class!(
    #[unsafe(super = UITextPosition)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIMobileTextPosition"]
    #[ivars = TextPositionIvars]
    struct TextPosition;
    unsafe impl NSObjectProtocol for TextPosition {}
);

impl TextPosition {
    fn new(
        offset: usize,
        session: Rc<()>,
        main_thread: MainThreadMarker,
    ) -> Retained<UITextPosition> {
        let this = Self::alloc(main_thread).set_ivars(TextPositionIvars { offset, session });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

struct TextRangeIvars {
    range: Range<usize>,
    session: Rc<()>,
}

define_class!(
    #[unsafe(super = UITextRange)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIMobileTextRange"]
    #[ivars = TextRangeIvars]
    struct TextRange;
    unsafe impl NSObjectProtocol for TextRange {}
    impl TextRange {
        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            TextPosition::new(
                self.ivars().range.start,
                self.ivars().session.clone(),
                self.mtm(),
            )
        }
        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            TextPosition::new(
                self.ivars().range.end,
                self.ivars().session.clone(),
                self.mtm(),
            )
        }
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool {
            self.ivars().range.is_empty()
        }
    }
);

impl TextRange {
    fn new(
        range: Range<usize>,
        session: Rc<()>,
        main_thread: MainThreadMarker,
    ) -> Retained<UITextRange> {
        let this = Self::alloc(main_thread).set_ivars(TextRangeIvars { range, session });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

struct SelectionRectIvars {
    rect: CGRect,
    contains_start: bool,
    contains_end: bool,
}

define_class!(
    #[unsafe(super = UITextSelectionRect)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIMobileTextSelectionRect"]
    #[ivars = SelectionRectIvars]
    struct SelectionRect;
    unsafe impl NSObjectProtocol for SelectionRect {}
    impl SelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect {
            self.ivars().rect
        }
        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool {
            self.ivars().contains_start
        }
        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool {
            self.ivars().contains_end
        }
        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool {
            false
        }
        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection {
            NSWritingDirection::Natural
        }
    }
);

pub(super) struct TextInputIvars {
    handler: RcWeak<RefCell<Option<PlatformInputHandler>>>,
    input: RcWeak<RefCell<Option<InputCallback>>>,
    element: Cell<Option<CGRect>>,
    tokenizer: RefCell<Option<Retained<UITextInputStringTokenizer>>>,
    keyboard_type: Cell<KeyboardType>,
    input_field: Cell<Option<gpui::FocusId>>,
    session: RefCell<Rc<()>>,
    configuration: RefCell<TextInputConfiguration>,
    delegate: RefCell<Weak<ProtocolObject<dyn UITextInputDelegate>>>,
    marked_style: RefCell<Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>>,
    keyboard_desired: Cell<bool>,
    keyboard_eligible: Cell<bool>,
    reconciling_responder: Cell<bool>,
    reset_responder: Cell<bool>,
    update_pending: Cell<bool>,
    configuration_changed: Cell<bool>,
    selection_changed: Cell<bool>,
    content_changed: Cell<bool>,
    // Set with the notification flags: UIKit must read geometry only after GPUI lays the edit out.
    layout_pending: Cell<bool>,
    native_edit: Cell<bool>,
}

define_class!(
    #[unsafe(super = UIView)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIMobileTextInputView"]
    #[ivars = TextInputIvars]
    pub(super) struct TextInputView;

    unsafe impl NSObjectProtocol for TextInputView {}

    unsafe impl UITextInteractionDelegate for TextInputView {
        #[unsafe(method(interactionShouldBegin:atPoint:))]
        fn should_begin_interaction(&self, _interaction: &UITextInteraction, _point: CGPoint) -> bool {
            self.isFirstResponder() && self.ivars().element.get().is_some()
        }

        #[unsafe(method(interactionWillBegin:))]
        fn interaction_will_begin(&self, _interaction: &UITextInteraction) {
            self.commit_composition();
        }
    }

    unsafe impl UIResponderStandardEditActions for TextInputView {
        #[unsafe(method(copy:))]
        unsafe fn copy(&self, _sender: Option<&AnyObject>) {
            self.copy_selection(false);
        }

        #[unsafe(method(cut:))]
        unsafe fn cut(&self, _sender: Option<&AnyObject>) {
            self.copy_selection(true);
        }

        #[unsafe(method(paste:))]
        unsafe fn paste(&self, _sender: Option<&AnyObject>) {
            if !self.isFirstResponder() {
                return;
            }
            // Read only after the user invokes Paste on the main thread.
            if let Some(text) = unsafe { UIPasteboard::generalPasteboard().string() } {
                self.edit(|handler| handler.paste(ClipboardItem::new_string(text.to_string())));
            }
        }

        #[unsafe(method(selectAll:))]
        unsafe fn select_all(&self, _sender: Option<&AnyObject>) {
            if !self.isFirstResponder() {
                return;
            }
            self.commit_composition();
            self.edit(|handler| {
                if let Some(range) = document_range(handler) {
                    handler.set_selected_text_range(range);
                }
            });
            self.state_changed(TextInputStateChange::SelectionChanged);
        }
    }

    impl TextInputView {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            (|| {
                if !self.isFirstResponder() {
                    return None;
                }
                let target: Option<Retained<UIView>> =
                    unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
                let target = target?;
                // Handle subviews can be just outside the field.
                let text_view: &UIView = self;
                let within_field = self
                    .ivars()
                    .element
                    .get()
                    .is_some_and(|bounds| rect_contains(bounds, point));
                (!std::ptr::eq(&*target, text_view) || within_field).then_some(target)
            })()
        }

        // UIKit owns contacts on the focused text surface. Passing these to
        // GPUI would also invoke gpui-kit's synthetic long press and edit menu.
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, _: &AnyObject, _: Option<&UIEvent>) {}
        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, _: &AnyObject, _: Option<&UIEvent>) {}
        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, _: &AnyObject, _: Option<&UIEvent>) {}
        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, _: &AnyObject, _: Option<&UIEvent>) {}

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(&self, action: objc2::runtime::Sel, sender: Option<&AnyObject>) -> bool {
            if [sel!(copy:), sel!(cut:), sel!(paste:), sel!(selectAll:)].contains(&action) {
                self.can_edit(action)
            } else {
                unsafe { msg_send![super(self), canPerformAction: action, withSender: sender] }
            }
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            unsafe {
                let _: () = msg_send![super(self), didMoveToWindow];
            }
            if self.ivars().keyboard_desired.get() {
                self.refresh_keyboard();
            }
        }

        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            self.ivars().keyboard_desired.get()
                && self.ivars().keyboard_eligible.get()
                && self.window().is_some_and(|window| window.isKeyWindow())
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let was_first_responder = self.isFirstResponder();
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned && was_first_responder && !self.ivars().reconciling_responder.get() {
                // A native responder change can end editing while GPUI focus stays put.
                self.commit_composition();
                self.ivars().keyboard_desired.set(false);
                self.ivars().keyboard_eligible.set(false);
                self.invalidate_session();
            }
            resigned
        }

        #[unsafe(method(reconcileTextInput))]
        fn reconcile_text_input(&self) {
            self.ivars().update_pending.set(false);
            if self.ivars().reset_responder.replace(false) && self.isFirstResponder() {
                self.resign_for_reconciliation();
            }
            let desired = self.ivars().keyboard_desired.get();
            let state = desired
                .then(|| {
                    self.with_handler(|handler| {
                        let selection = handler.selected_text_range(false)?;
                        let document = document_range(handler);
                        if document.is_some_and(|document| !contains_range(&document, &selection.range))
                        {
                            return None;
                        }
                        // Basic keyboard input also works for older adapters which only expose a selection.
                        Some(handler.element_bounds().map(native_rect))
                    })
                    .flatten()
                })
                .flatten();
            self.ivars().element.set(state.flatten());
            self.ivars().keyboard_eligible.set(state.is_some());
            if self.canBecomeFirstResponder() {
                if !self.isFirstResponder() {
                    self.becomeFirstResponder();
                }
            } else if self.isFirstResponder() {
                self.commit_composition();
                self.resign_for_reconciliation();
            }
            if self.ivars().configuration_changed.replace(false) && self.isFirstResponder() {
                self.reloadInputViews();
            }
            // Keep the flags until the frame that lays out the edit (see `layout_committed`).
            let laid_out = !self.ivars().layout_pending.get();
            let content_changed = laid_out && self.ivars().content_changed.replace(false);
            let selection_changed = laid_out && self.ivars().selection_changed.replace(false);
            if content_changed || selection_changed {
                if let Some(delegate) = self.inputDelegate() {
                    let input = Some(ProtocolObject::from_ref(self));
                    // GPUI only reports post-edit invalidation. Defer until its
                    // Window borrow is released before UIKit queries the handler.
                    if content_changed {
                        delegate.textWillChange(input);
                    }
                    delegate.selectionWillChange(input);
                    delegate.selectionDidChange(input);
                    if content_changed {
                        delegate.textDidChange(input);
                    }
                }
            }
        }
    }

    unsafe impl UIKeyInput for TextInputView {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            self.with_handler(|handler| {
                if let Some(range) = document_range(handler) {
                    !range.is_empty()
                } else {
                    handler
                        .selected_text_range(false)
                        .is_some_and(|selection| selection.range.end > 0)
                }
            })
            .unwrap_or(false)
        }
        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            if self.isFirstResponder() {
                self.insert_committed_text(&text.to_string());
            }
        }
        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            if !self.isFirstResponder() {
                return;
            }
            self.edit(|handler| {
                let Some(selection) = handler.selected_text_range(false) else {
                    return;
                };
                let mut range = selection.range;
                if range.is_empty() {
                    let start = handler
                        .text_input_editable_range()
                        .map_or(0, |range| range.start);
                    if range.start <= start {
                        return;
                    }
                    let Some(text) = read_text(handler, start..range.start) else {
                        return;
                    };
                    let Some(character) =
                        composed_character_range(&text, text.length().saturating_sub(1))
                    else {
                        return;
                    };
                    range.start = start + character.start;
                }
                if checked_text_edit_range(handler, &range) {
                    if let Some(marked) = handler
                        .marked_text_range()
                        .filter(|marked| contains_range(marked, &range))
                    {
                        // Deletion within the active preedit must keep the rest marked.
                        if let Some(marked_text) = read_text(handler, marked.clone()) {
                            let prefix = marked_text.substringToIndex(range.start - marked.start);
                            let suffix = marked_text.substringFromIndex(range.end - marked.start);
                            let caret = prefix.length();
                            handler.replace_and_mark_text_in_range(
                                Some(marked),
                                &format!("{prefix}{suffix}"),
                                Some(caret..caret),
                            );
                            return;
                        }
                    }
                    handler.replace_text_in_range(Some(range), "");
                }
            });
        }
    }

    unsafe impl UITextInputTraits for TextInputView {
        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            Self::native_keyboard_type(self.ivars().keyboard_type.get())
        }
        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {
            if self.ivars().configuration.borrow().autocorrect {
                UITextAutocorrectionType::Yes
            } else {
                UITextAutocorrectionType::No
            }
        }
        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization_type(&self) -> UITextAutocapitalizationType {
            match self.ivars().configuration.borrow().autocapitalize {
                Autocapitalize::None => UITextAutocapitalizationType::None,
                Autocapitalize::Words => UITextAutocapitalizationType::Words,
                Autocapitalize::Sentences => UITextAutocapitalizationType::Sentences,
                Autocapitalize::Characters => UITextAutocapitalizationType::AllCharacters,
            }
        }
        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {
            if self.ivars().configuration.borrow().suggestions {
                UITextSpellCheckingType::Yes
            } else {
                UITextSpellCheckingType::No
            }
        }
        #[unsafe(method(inlinePredictionType))]
        fn inline_prediction_type(&self) -> UITextInlinePredictionType {
            if self.ivars().configuration.borrow().suggestions {
                UITextInlinePredictionType::Yes
            } else {
                UITextInlinePredictionType::No
            }
        }
        #[unsafe(method(returnKeyType))]
        fn return_key_type(&self) -> UIReturnKeyType {
            match self.ivars().configuration.borrow().input_action {
                TextInputAction::Unspecified | TextInputAction::Enter | TextInputAction::Previous => {
                    UIReturnKeyType::Default
                }
                TextInputAction::Done => UIReturnKeyType::Done,
                TextInputAction::Go => UIReturnKeyType::Go,
                TextInputAction::Next => UIReturnKeyType::Next,
                TextInputAction::Search => UIReturnKeyType::Search,
                TextInputAction::Send => UIReturnKeyType::Send,
            }
        }
    }

    unsafe impl UITextInput for TextInputView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            self.validated_range(range).and_then(|range| {
                self.with_handler(|handler| read_text(handler, range))
                    .flatten()
            })
        }
        #[unsafe(method(replaceRange:withText:))]
        fn replace_range(&self, range: &UITextRange, text: &NSString) {
            if let Some(range) = self.validated_range(range) {
                self.edit(|handler| {
                    if exact_edit_range(handler, &range) {
                        handler.replace_text_in_range(Some(range), &text.to_string());
                    }
                });
            }
        }
        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            self.with_handler(|handler| {
                let selection = handler.selected_text_range(false)?;
                checked_text_edit_range(handler, &selection.range).then_some(selection)
            })
            .flatten()
            .map(|selection| self.new_range(selection.range))
        }
        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            if let Some(range) = range.and_then(|range| self.validated_range(range)) {
                self.edit(|handler| {
                    if exact_edit_range(handler, &range) {
                        handler.set_selected_text_range(range);
                    }
                });
            }
        }
        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            self.with_handler(|handler| {
                let range = handler.marked_text_range()?;
                allowed_range(handler, &range).then_some(range)
            })
            .flatten()
            .map(|range| self.new_range(range))
        }
        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(
            &self,
        ) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            self.ivars().marked_style.borrow().clone()
        }
        #[unsafe(method(setMarkedTextStyle:))]
        unsafe fn set_marked_text_style(
            &self,
            style: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>,
        ) {
            *self.ivars().marked_style.borrow_mut() = style.map(|style| style.copy());
        }
        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selection: NSRange) {
            self.mark_text(text, selection);
        }
        #[unsafe(method(setAttributedMarkedText:selectedRange:))]
        fn set_attributed_marked_text(&self, text: Option<&NSAttributedString>, selection: NSRange) {
            let text = text.map(NSAttributedString::string);
            self.mark_text(text.as_deref(), selection);
        }
        #[unsafe(method(insertDictationResult:))]
        fn insert_dictation_result(&self, phrases: &NSArray<UIDictationPhrase>) {
            let text: String = phrases
                .iter()
                .map(|phrase| phrase.text().to_string())
                .collect();
            self.insert_committed_text(&text);
        }
        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.edit(PlatformInputHandler::unmark_text);
        }
        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            self.new_position(self.document_range().map_or(0, |range| range.start))
        }
        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            self.new_position(self.document_range().map_or(0, |range| range.end))
        }
        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range(
            &self,
            start: &UITextPosition,
            end: &UITextPosition,
        ) -> Option<Retained<UITextRange>> {
            (|| {
                let start = self.validated_offset(start)?;
                let end = self.validated_offset(end)?;
                let range = start.min(end)..start.max(end);
                contains_range(&self.document_range()?, &range).then(|| self.new_range(range))
            })()
        }
        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_offset(
            &self,
            position: &UITextPosition,
            offset: isize,
        ) -> Option<Retained<UITextPosition>> {
            (|| {
                let position = self.validated_offset(position)?;
                let range = self.document_range()?;
                let offset = checked_offset(position, offset, range.end)?;
                (offset >= range.start).then(|| self.new_position(offset))
            })()
        }
        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_direction(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
            offset: isize,
        ) -> Option<Retained<UITextPosition>> {
            (|| {
                self.validated_offset(position)?;
                if direction == UITextLayoutDirection::Left {
                    return self.positionFromPosition_offset(position, offset.checked_neg()?);
                }
                if direction == UITextLayoutDirection::Right {
                    return self.positionFromPosition_offset(position, offset);
                }
                let rectangle = self.caretRectForPosition(position);
                let sign = if direction == UITextLayoutDirection::Up {
                    -1.0
                } else {
                    1.0
                };
                self.closestPositionToPoint(CGPoint::new(
                    rectangle.origin.x,
                    rectangle.origin.y + rectangle.size.height * (0.5 + sign * offset as f64),
                ))
            })()
        }
        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(
            &self,
            position: &UITextPosition,
            other: &UITextPosition,
        ) -> NSComparisonResult {
            let (Some(position), Some(other)) = (
                self.validated_offset(position),
                self.validated_offset(other),
            ) else {
                return NSComparisonResult::Same;
            };
            match position.cmp(&other) {
                std::cmp::Ordering::Less => NSComparisonResult::Ascending,
                std::cmp::Ordering::Equal => NSComparisonResult::Same,
                std::cmp::Ordering::Greater => NSComparisonResult::Descending,
            }
        }
        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_from_position(&self, start: &UITextPosition, end: &UITextPosition) -> isize {
            let (Some(start), Some(end)) = (
                self.validated_offset(start)
                    .and_then(|offset| isize::try_from(offset).ok()),
                self.validated_offset(end)
                    .and_then(|offset| isize::try_from(offset).ok()),
            ) else {
                return 0;
            };
            end.saturating_sub(start)
        }
        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> {
            self.ivars().delegate.borrow().load()
        }
        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            *self.ivars().delegate.borrow_mut() = delegate.map(Weak::new).unwrap_or_default();
        }
        #[unsafe(method_id(tokenizer))]
        fn input_tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            ProtocolObject::from_retained(self.tokenizer())
        }
        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest_position(
            &self,
            range: &UITextRange,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextPosition>> {
            (|| {
                let range = self.validated_range(range)?;
                let offset = if direction == UITextLayoutDirection::Left
                    || direction == UITextLayoutDirection::Up
                {
                    range.start
                } else {
                    range.end
                };
                Some(self.new_position(offset))
            })()
        }
        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extending_range(
            &self,
            position: &UITextPosition,
            direction: UITextLayoutDirection,
        ) -> Option<Retained<UITextRange>> {
            (|| {
                let offset = self.validated_offset(position)?;
                let backwards =
                    direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up;
                self.character_range(if backwards {
                    offset.checked_sub(1)?
                } else {
                    offset
                })
            })()
        }
        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_writing_direction(
            &self,
            _position: &UITextPosition,
            _direction: UITextStorageDirection,
        ) -> NSWritingDirection {
            NSWritingDirection::Natural
        }
        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_writing_direction(&self, _direction: NSWritingDirection, _range: &UITextRange) {
            // GPUI owns paragraph styling and does not expose a setter.
        }
        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: &UITextRange) -> CGRect {
            self.validated_range(range)
                .and_then(|range| self.bounds(range))
                .unwrap_or(CGRect::ZERO)
        }
        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, position: &UITextPosition) -> CGRect {
            self.validated_offset(position)
                .and_then(|offset| self.bounds(offset..offset))
                .map(nonempty_caret_rect)
                .unwrap_or(CGRect::ZERO)
        }
        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            let bounds = self
                .validated_range(range)
                .and_then(|range| self.with_handler(|handler| selection_bounds(handler, range)))
                .unwrap_or_default();
            let count = bounds.len();
            let rectangles = bounds
                .into_iter()
                .enumerate()
                .map(|(index, bounds)| {
                    let this = SelectionRect::alloc(self.mtm()).set_ivars(SelectionRectIvars {
                        rect: native_rect(bounds),
                        contains_start: index == 0,
                        contains_end: index + 1 == count,
                    });
                    let this: Retained<SelectionRect> = unsafe { msg_send![super(this), init] };
                    this.into_super()
                })
                .collect::<Vec<_>>();
            NSArray::from_retained_slice(&rectangles)
        }
        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            self.with_handler(|handler| {
                let document = document_range(handler)?;
                closest_index(handler, point, document)
            })
            .flatten()
            .map(|offset| self.new_position(offset))
        }
        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_within_range(
            &self,
            point: CGPoint,
            range: &UITextRange,
        ) -> Option<Retained<UITextPosition>> {
            (|| {
                let range = self.validated_range(range)?;
                let position = self.closestPositionToPoint(point)?;
                Some(
                    self.new_position(
                        self.validated_offset(&position)?
                            .clamp(range.start, range.end),
                    ),
                )
            })()
        }
        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at_point(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            (|| {
                let position = self.closestPositionToPoint(point)?;
                let offset = self.validated_offset(&position)?;
                self.character_range(offset)
                    .or_else(|| Some(self.new_range(offset..offset)))
            })()
        }
        #[unsafe(method_id(textInputView))]
        fn text_input_view(&self) -> Retained<UIView> {
            self.retain().into_super()
        }
    }

);

impl TextInputView {
    pub(super) fn new(
        handler: &Rc<RefCell<Option<PlatformInputHandler>>>,
        input: &Rc<RefCell<Option<InputCallback>>>,
        main_thread: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(TextInputIvars {
            handler: Rc::downgrade(handler),
            input: Rc::downgrade(input),
            element: Cell::new(None),
            tokenizer: RefCell::new(None),
            keyboard_type: Cell::new(KeyboardType::Default),
            input_field: Cell::new(None),
            session: RefCell::new(Rc::new(())),
            configuration: RefCell::new(TextInputConfiguration::default()),
            delegate: RefCell::new(Weak::default()),
            marked_style: RefCell::new(None),
            keyboard_desired: Cell::new(false),
            keyboard_eligible: Cell::new(false),
            reconciling_responder: Cell::new(false),
            reset_responder: Cell::new(false),
            update_pending: Cell::new(false),
            configuration_changed: Cell::new(false),
            selection_changed: Cell::new(false),
            content_changed: Cell::new(false),
            layout_pending: Cell::new(false),
            native_edit: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        view.setOpaque(false);
        view.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        // UIKit supplies the edit menu, recognizers, and selection handles.
        let interaction =
            UITextInteraction::textInteractionForMode(UITextInteractionMode::Editable, main_thread);
        unsafe {
            interaction.setTextInput(Some(&view));
        }
        interaction.setDelegate(Some(ProtocolObject::from_ref(&*view)));
        view.addInteraction(ProtocolObject::from_ref(&*interaction));
        view
    }

    pub(super) fn detach(&self) {
        unsafe {
            NSObject::cancelPreviousPerformRequestsWithTarget(self);
        }
        for interaction in self.interactions().iter() {
            let object: &AnyObject = interaction.as_ref();
            if let Some(interaction) = object.downcast_ref::<UITextInteraction>() {
                unsafe {
                    interaction.setTextInput(None);
                }
            }
        }
        self.setInputDelegate(None);
        self.ivars().keyboard_desired.set(false);
        self.ivars().keyboard_eligible.set(false);
        self.resignFirstResponder();
        self.ivars().tokenizer.borrow_mut().take();
        self.removeFromSuperview();
    }

    pub(super) fn commit_composition(&self) {
        self.with_handler(|handler| {
            if handler.marked_text_range().is_some() {
                handler.unmark_text();
            }
        });
    }

    pub(super) fn has_input_field(&self) -> bool {
        self.ivars().input_field.get().is_some()
    }

    pub(super) fn native_keyboard_type(keyboard_type: KeyboardType) -> UIKeyboardType {
        match keyboard_type {
            KeyboardType::Default => UIKeyboardType::Default,
            KeyboardType::EmailAddress => UIKeyboardType::EmailAddress,
            KeyboardType::Phone => UIKeyboardType::PhonePad,
            KeyboardType::NumberPad => UIKeyboardType::NumberPad,
            KeyboardType::URL => UIKeyboardType::URL,
            KeyboardType::Decimal => UIKeyboardType::DecimalPad,
        }
    }

    pub(super) fn insert_committed_text(&self, text: &str) -> bool {
        if text == "\n" || text == "\r" {
            let focused = self.with_handler(|handler| handler.selected_text_range(false).is_some());
            if focused != Some(true) {
                return focused.is_some() || self.has_input_field();
            }
            self.commit_composition();
            let action = self.ivars().configuration.borrow().input_action;
            let handled = self.dispatch_enter();
            match return_key(action) {
                // As UITextField does: Return submits and the keyboard closes; GPUI focus stays.
                ReturnKey::Submit => {
                    self.resignFirstResponder();
                    return true;
                }
                ReturnKey::Newline if handled => return true,
                ReturnKey::Newline => {}
            }
        }
        self.edit(|handler| handler.replace_text_in_range(None, text)) || self.has_input_field()
    }

    fn dispatch_enter(&self) -> bool {
        let Some(input) = self.ivars().input.upgrade() else {
            return false;
        };
        let Ok(mut input) = input.try_borrow_mut() else {
            return false;
        };
        let Some(callback) = input.as_mut() else {
            return false;
        };
        !callback(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: "enter".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }))
        .propagate
    }

    fn mark_text(&self, text: Option<&NSString>, selection: NSRange) {
        let text = text.map(ToString::to_string).unwrap_or_default();
        let selection = checked_range(
            selection.location,
            selection.length,
            text.encode_utf16().count(),
        );
        self.edit(|handler| handler.replace_and_mark_text_in_range(None, &text, selection));
    }

    fn tokenizer(&self) -> Retained<UITextInputStringTokenizer> {
        if let Some(tokenizer) = self.ivars().tokenizer.borrow().clone() {
            return tokenizer;
        }
        let tokenizer = unsafe {
            UITextInputStringTokenizer::initWithTextInput(
                UITextInputStringTokenizer::alloc(self.mtm()),
                self,
            )
        };
        *self.ivars().tokenizer.borrow_mut() = Some(tokenizer.clone());
        tokenizer
    }

    fn can_edit(&self, action: objc2::runtime::Sel) -> bool {
        if !self.isFirstResponder() {
            return false;
        }
        self.with_handler(|handler| {
            let Some(selection) = handler.selected_text_range(false) else {
                return false;
            };
            if action == sel!(paste:) {
                // Pasteboard validation runs on the UIKit main thread.
                return unsafe { UIPasteboard::generalPasteboard().hasStrings() };
            }
            let Some(document) = document_range(handler) else {
                return false;
            };
            if action == sel!(selectAll:) {
                !document.is_empty() && selection.range != document
            } else {
                !selection.range.is_empty() && contains_range(&document, &selection.range)
            }
        })
        .unwrap_or(false)
    }

    fn copy_selection(&self, cut: bool) {
        if !self.isFirstResponder() {
            return;
        }
        let copy = |handler: &mut PlatformInputHandler| {
            let Some(selection) = handler
                .selected_text_range(false)
                .filter(|selection| !selection.range.is_empty())
            else {
                return;
            };
            let Some(text) = read_text(handler, selection.range.clone()) else {
                return;
            };
            // The responder and clipboard access are both main-thread bound.
            unsafe {
                UIPasteboard::generalPasteboard().setString(Some(&text));
            }
            if cut {
                handler.replace_text_in_range(Some(selection.range), "");
            }
        };
        if cut {
            self.edit(copy);
        } else {
            self.with_handler(copy);
        }
    }

    fn resign_for_reconciliation(&self) {
        // UIKit may synchronously finish a previous composition here. The
        // previous handler has already been replaced when focus changes.
        self.ivars().reconciling_responder.set(true);
        self.resignFirstResponder();
        self.ivars().reconciling_responder.set(false);
    }

    fn validated_offset(&self, position: &UITextPosition) -> Option<usize> {
        let position = position.downcast_ref::<TextPosition>()?;
        Rc::ptr_eq(&position.ivars().session, &self.ivars().session.borrow())
            .then_some(position.ivars().offset)
    }

    fn validated_range(&self, range: &UITextRange) -> Option<Range<usize>> {
        let range = range.downcast_ref::<TextRange>()?;
        Rc::ptr_eq(&range.ivars().session, &self.ivars().session.borrow())
            .then(|| range.ivars().range.clone())
    }

    fn new_position(&self, offset: usize) -> Retained<UITextPosition> {
        TextPosition::new(offset, self.ivars().session.borrow().clone(), self.mtm())
    }

    fn new_range(&self, range: Range<usize>) -> Retained<UITextRange> {
        TextRange::new(range, self.ivars().session.borrow().clone(), self.mtm())
    }

    fn invalidate_session(&self) {
        // Retaining the token in native objects prevents identity reuse, even
        // after returning to a field or destroying and recreating a responder.
        *self.ivars().session.borrow_mut() = Rc::new(());
    }

    fn with_handler<R>(&self, callback: impl FnOnce(&mut PlatformInputHandler) -> R) -> Option<R> {
        if self.ivars().reconciling_responder.get() || self.ivars().reset_responder.get() {
            return None;
        }
        let slot = self.ivars().handler.upgrade()?;
        // GPUI may dispatch effects from an input mutation. Leave the slot
        // unborrowed so those effects can take or install a handler.
        let mut handler = slot.borrow_mut().take()?;
        let result = handler
            .query_accepts_focused_text_input()
            .then(|| callback(&mut handler));
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(handler);
        }
        result
    }

    fn edit(&self, callback: impl FnOnce(&mut PlatformInputHandler)) -> bool {
        let previous = self.ivars().native_edit.replace(true);
        let handled = self
            .with_handler(|handler| {
                let selected = handler.selected_text_range(false);
                let marked = handler.marked_text_range();
                let selection_allowed = selected
                    .is_some_and(|selection| checked_text_edit_range(handler, &selection.range));
                let marked_allowed =
                    marked.is_none_or(|range| checked_text_edit_range(handler, &range));
                if selection_allowed && marked_allowed {
                    callback(handler);
                }
            })
            .is_some();
        self.ivars().native_edit.set(previous);
        if handled {
            // UIKit moved its caret during this edit, so it must re-query once laid out.
            self.schedule_notification(false);
        }
        handled
    }

    fn document_range(&self) -> Option<Range<usize>> {
        self.with_handler(document_range).flatten()
    }

    fn bounds(&self, range: Range<usize>) -> Option<CGRect> {
        self.with_handler(|handler| {
            if !allowed_range(handler, &range) {
                return None;
            }
            handler.bounds_for_range(range)
        })
        .flatten()
        .map(native_rect)
    }

    fn character_range(&self, offset: usize) -> Option<Retained<UITextRange>> {
        let (document_range, text) = self.document_text()?;
        let character = composed_character_range(&text, offset.checked_sub(document_range.start)?)?;
        Some(self.new_range(
            (document_range.start + character.start)..(document_range.start + character.end),
        ))
    }

    fn document_text(&self) -> Option<(Range<usize>, Retained<NSString>)> {
        self.with_handler(|handler| {
            let range = document_range(handler)?;
            let text = read_text(handler, range.clone())?;
            Some((range, text))
        })
        .flatten()
    }

    pub(super) fn set_keyboard_visible(&self, visible: bool) {
        self.ivars().keyboard_desired.set(visible);
        self.refresh_keyboard();
    }

    pub(super) fn set_keyboard_type(&self, keyboard_type: KeyboardType) {
        if self.ivars().keyboard_type.replace(keyboard_type) != keyboard_type {
            self.ivars().configuration_changed.set(true);
            self.refresh_keyboard();
        }
    }

    pub(super) fn set_input_field(&self, field: Option<gpui::FocusId>) -> bool {
        // Taking the handler during draw must not clear this identity: the
        // replacement adapter can still represent the same focused document.
        if self.ivars().input_field.replace(field) != field {
            self.invalidate_session();
            if field.is_some() {
                self.ivars().reset_responder.set(true);
                self.schedule_notification(true);
                self.set_keyboard_type(KeyboardType::Default);
                self.set_keyboard_visible(true);
            }
            true
        } else {
            false
        }
    }

    pub(super) fn refresh_keyboard(&self) {
        if self.ivars().update_pending.replace(true) {
            return;
        }
        // Draw temporarily takes the handler and owns the GPUI Window borrow.
        // A single deferred reconciliation observes its final state, never a
        // stale queued request to become first responder after focus was lost.
        unsafe {
            self.performSelector_withObject_afterDelay(sel!(reconcileTextInput), None, 0.0);
        }
    }

    pub(super) fn set_configuration(&self, configuration: &TextInputConfiguration) {
        if *self.ivars().configuration.borrow() == *configuration {
            return;
        }
        *self.ivars().configuration.borrow_mut() = configuration.clone();
        self.ivars().configuration_changed.set(true);
        self.refresh_keyboard();
    }

    pub(super) fn state_changed(&self, change: TextInputStateChange) {
        match change {
            TextInputStateChange::FocusGained => {
                self.schedule_notification(true);
                self.set_keyboard_visible(true);
            }
            TextInputStateChange::FocusLost => {
                self.ivars().element.set(None);
                self.invalidate_session();
                self.ivars().input_field.set(None);
                self.set_keyboard_visible(false);
            }
            TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => {
                if self.ivars().native_edit.get() {
                    return;
                }
                self.schedule_notification(matches!(change, TextInputStateChange::ContentChanged));
                self.refresh_keyboard();
            }
        }
    }

    /// Asks for UIKit's selection (and optionally content) notification once GPUI has laid out.
    fn schedule_notification(&self, content: bool) {
        let ivars = self.ivars();
        ivars.layout_pending.set(true);
        ivars.selection_changed.set(true);
        if content {
            ivars.content_changed.set(true);
        }
    }

    /// Called after GPUI paints a frame. `bounds_for_range` reads the last painted
    /// layout, so UIKit may only re-query caret geometry from this point on.
    pub(super) fn layout_committed(&self) {
        if self.ivars().layout_pending.replace(false) {
            self.refresh_keyboard();
        }
    }

    pub(super) fn keyboard_visible(&self) -> bool {
        self.ivars().keyboard_desired.get()
    }
}

/// What the return key does in a field, decided by its configured action.
#[derive(Debug, PartialEq, Eq)]
enum ReturnKey {
    Newline,
    Submit,
}

/// Only Enter (and legacy handlers that set no action) insert a line break;
/// every other action (Done, Go, Search, Send, Next, Previous) submits.
fn return_key(action: TextInputAction) -> ReturnKey {
    match action {
        TextInputAction::Unspecified | TextInputAction::Enter => ReturnKey::Newline,
        _ => ReturnKey::Submit,
    }
}

fn rect_contains(rect: CGRect, point: CGPoint) -> bool {
    let end = rect.max();
    point.x >= rect.origin.x && point.x < end.x && point.y >= rect.origin.y && point.y < end.y
}

fn native_rect(bounds: gpui::Bounds<gpui::Pixels>) -> CGRect {
    CGRect::new(
        CGPoint::new(f64::from(bounds.origin.x), f64::from(bounds.origin.y)),
        CGSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
    )
}

fn selection_bounds(
    handler: &mut PlatformInputHandler,
    range: Range<usize>,
) -> Vec<gpui::Bounds<gpui::Pixels>> {
    if range.is_empty() || !allowed_range(handler, &range) {
        return Vec::new();
    }
    let bounds = handler.selection_bounds_for_range(range.clone());
    if !bounds.is_empty() {
        return bounds;
    }
    // Older handlers (including gpui-kit 0.11) expose caret geometry only.
    // Two caret positions on one line define its selection rectangle.
    let Some(start) = handler.bounds_for_range(range.start..range.start) else {
        return Vec::new();
    };
    let Some(end) = handler.bounds_for_range(range.end..range.end) else {
        return Vec::new();
    };
    if (start.origin.y - end.origin.y).abs() > px(0.5) {
        return Vec::new();
    }
    let left = start.origin.x.min(end.origin.x);
    let width = (start.origin.x - end.origin.x).abs().max(px(1.));
    vec![gpui::Bounds::new(
        gpui::point(left, start.origin.y),
        gpui::size(width, start.size.height),
    )]
}

fn closest_index(
    handler: &mut PlatformInputHandler,
    point: CGPoint,
    document: Range<usize>,
) -> Option<usize> {
    if document.is_empty() {
        return Some(document.start);
    }
    let point = gpui::point(px(point.x as f32), px(point.y as f32));
    if let Some(offset) = handler
        .character_index_for_point(point)
        .filter(|offset| document.contains(offset) || *offset == document.end)
    {
        return Some(offset);
    }
    // An adapter may only hit test glyphs. Handle padding, an empty line, and
    // horizontal drags beyond the first or last glyph of single-line fields.
    let start = handler.bounds_for_range(document.start..document.start)?;
    let end = handler.bounds_for_range(document.end..document.end)?;
    if point.y < start.origin.y {
        return Some(document.start);
    }
    if point.y > end.origin.y + end.size.height {
        return Some(document.end);
    }
    if (start.origin.y - end.origin.y).abs() <= px(0.5) {
        let from_start = (point.x - start.origin.x).abs();
        let from_end = (point.x - end.origin.x).abs();
        return Some(if from_start <= from_end {
            document.start
        } else {
            document.end
        });
    }
    None
}

fn nonempty_caret_rect(mut rect: CGRect) -> CGRect {
    // GPUI can report a zero-width insertion location; UIKit needs a visible caret.
    rect.size.width = rect.size.width.max(1.);
    rect
}

fn contains_range(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.start <= inner.end && inner.end <= outer.end
}

fn document_range(handler: &mut PlatformInputHandler) -> Option<Range<usize>> {
    handler
        .text_input_editable_range()
        .or_else(|| handler.text_length_utf16().map(|length| 0..length))
        .filter(|range| range.start <= range.end)
}

fn allowed_range(handler: &mut PlatformInputHandler, range: &Range<usize>) -> bool {
    document_range(handler).is_some_and(|editable| contains_range(&editable, range))
}

fn checked_text_edit_range(handler: &mut PlatformInputHandler, range: &Range<usize>) -> bool {
    // Legacy handlers can receive keyboard input without length metadata.
    document_range(handler).is_none_or(|document| contains_range(&document, range))
}

fn exact_edit_range(handler: &mut PlatformInputHandler, range: &Range<usize>) -> bool {
    if !checked_text_edit_range(handler, range) {
        return false;
    }
    for offset in [range.start, range.end] {
        let mut adjusted = None;
        handler.text_for_range(offset..offset, &mut adjusted);
        if adjusted.is_some_and(|adjusted| adjusted != (offset..offset)) {
            return false;
        }
    }
    true
}

fn read_text(
    handler: &mut PlatformInputHandler,
    range: Range<usize>,
) -> Option<Retained<NSString>> {
    if !checked_text_edit_range(handler, &range) {
        return None;
    }
    let mut adjusted = None;
    let text = handler.text_for_range(range.clone(), &mut adjusted)?;
    // UIKit cannot represent an adjusted range alongside the returned string.
    // Do not shift the origin or expose text across an editable-region boundary.
    if adjusted.is_some_and(|adjusted| adjusted != range)
        || text.encode_utf16().count() != range.len()
    {
        return None;
    }
    Some(NSString::from_str(&text))
}

fn checked_range(location: usize, length: usize, document_length: usize) -> Option<Range<usize>> {
    let end = location.checked_add(length)?;
    (end <= document_length).then_some(location..end)
}

fn composed_character_range(text: &NSString, offset: usize) -> Option<Range<usize>> {
    // NSString uses UTF-16 and keeps surrogate pairs, combining marks, and
    // emoji sequences together. Check first: its API raises on an invalid index.
    if offset >= text.length() {
        return None;
    }
    let range = text.rangeOfComposedCharacterSequenceAtIndex(offset);
    checked_range(range.location, range.length, text.length())
}

fn checked_offset(position: usize, offset: isize, document_length: usize) -> Option<usize> {
    let position = position.checked_add_signed(offset)?;
    (position <= document_length).then_some(position)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_key_inserts_newlines_only_for_enter() {
        assert_eq!(return_key(TextInputAction::Enter), ReturnKey::Newline);
        assert_eq!(return_key(TextInputAction::Unspecified), ReturnKey::Newline);
    }

    #[test]
    fn return_key_submits_for_every_confirm_action() {
        for action in [
            TextInputAction::Done,
            TextInputAction::Go,
            TextInputAction::Next,
            TextInputAction::Previous,
            TextInputAction::Search,
            TextInputAction::Send,
        ] {
            assert_eq!(return_key(action), ReturnKey::Submit, "{action:?}");
        }
    }

    #[test]
    fn checked_range_rejects_overflow_and_out_of_document() {
        assert_eq!(checked_range(2, 3, 5), Some(2..5));
        assert_eq!(checked_range(2, 4, 5), None);
        assert_eq!(checked_range(usize::MAX, 1, usize::MAX), None);
    }
}
