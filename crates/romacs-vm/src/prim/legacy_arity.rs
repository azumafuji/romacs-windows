use crate::Primitive;

pub(super) fn arity(primitive: Primitive) -> (usize, Option<usize>) {
    use Primitive as Op;
    match primitive {
        Op::Add | Op::Sub | Op::Mul | Op::Vector | Op::Insert | Op::ByteString | Op::List | Op::Nconc | Op::InsertInherit
        | Op::InsertBeforeMarkers | Op::MakeHashTable | Op::Append => (0, None),
        Op::Div | Op::Less | Op::Equal | Op::ProcessLines | Op::Format | Op::Message | Op::Max | Op::DisplayError | Op::Min => {
            (1, None)
        }
        Op::Abs
        | Op::Inc
        | Op::Dec
        | Op::Car
        | Op::Cdr
        | Op::Length
        | Op::Nreverse
        | Op::CopySequence
        | Op::CharToByte
        | Op::ByteToChar
        | Op::SetMultibyte
        | Op::EncodeUtf8
        | Op::DecodeUtf8
        | Op::StringToBytes
        | Op::IsMultibyte
        | Op::InsertFileBytes
        | Op::Stringp
        | Op::Null
        | Op::FileDirectoryP
        | Op::Boundp
        | Op::BareSymbol
        | Op::YankPart
        | Op::MarkerPosition
        | Op::MarkerBuffer
        | Op::MarkerInsertionType
        | Op::DeleteOverlay
        | Op::OverlayStart
        | Op::OverlayEnd
        | Op::NextOverlayChange
        | Op::Consp
        | Op::CarSafe
        | Op::Symbolp
        | Op::ErrorMessage
        | Op::Clrhash
        | Op::HashTableCount
        | Op::HashTableP
        | Op::HashTableTest
        | Op::HashTableSize
        | Op::HashTableWeakness
        | Op::HashTableRehashSize
        | Op::HashTableRehashThreshold
        | Op::CopyHashTable
        | Op::HashTableKeys
        | Op::HashTableValues
        | Op::Integerp
        | Op::Fixnump
        | Op::Bignump
        | Op::MatchBeginning
        | Op::MatchEnd
        | Op::SetSyntaxTable
        | Op::DeleteWindowInternal
        | Op::Windowp
        | Op::WindowLiveP
        | Op::Keymapp
        | Op::UseLocalMap
        | Op::Kbd
        | Op::SymbolValue
        | Op::SpecialVariableP
        | Op::MakeVariableBufferLocal
        | Op::CustomVariableP
        | Op::DefvarBoundp
        | Op::DefvarFileLocal
        | Op::GetBuffer
        | Op::Fboundp
        | Op::Makunbound
        | Op::MakeLocalVariable => (1, Some(1)),
        Op::Cons
        | Op::Throw
        | Op::Aref
        | Op::Assq
        | Op::Setcar
        | Op::Setcdr
        | Op::DeleteRegion
        | Op::Substring
        | Op::Narrow
        | Op::Member
        | Op::Nth
        | Op::Get
        | Op::Eq
        | Op::Memq
        | Op::BufferSubstring
        | Op::SetMarkerInsertionType
        | Op::OverlayGet
        | Op::OverlaysIn
        | Op::Remhash
        | Op::HashTableContainsP
        | Op::HashNext
        | Op::HashKeyAt
        | Op::HashValueAt
        | Op::DisplayDefineFace
        | Op::Fset
        | Op::SetWindowPoint
        | Op::WindowParameter
        | Op::GlobalSetKey
        | Op::DefvarSetDefault
        | Op::DeepEqual
        | Op::Set => (2, Some(2)),
        Op::Apply => (1, None),
        Op::Aset
        | Op::Put
        | Op::YankPropertyRun
        | Op::YankFontLockFace
        | Op::YankCategory
        | Op::OverlayPut
        | Op::Puthash
        | Op::DefineHashTableTest
        | Op::SetWindowParameter
        | Op::MakeObsolete
        | Op::SetAdvertisedCallingConvention => (3, Some(3)),
        Op::Widen
        | Op::BufferString | Op::EncodeBufferUtf8 | Op::DecodeBufferUtf8 | Op::CacheStats | Op::CacheClear
        | Op::CacheEntries | Op::MakeMarker | Op::SyntaxTable | Op::StandardSyntaxTable | Op::SelectedWindow
        | Op::SelectedFrame | Op::CurrentGlobalMap | Op::EmacsLispMode | Op::Daemonp
        | Op::DaemonInitialized => (0, Some(0)),
        Op::ReadHostEvent | Op::CopyMarker => (0, Some(2)),
        Op::FormatModeLine => (1, Some(4)),
        Op::CopySyntaxTable
        | Op::WindowBuffer | Op::WindowStart | Op::WindowPoint | Op::FramePixelWidth | Op::FramePixelHeight
        | Op::FrameSelectedWindow | Op::MinibufferWindow | Op::WindowNewPixel | Op::WindowParent
        | Op::WindowNextSibling | Op::WindowPrevSibling | Op::WindowChild | Op::FrameRootWindow
        | Op::WindowParameters | Op::WindowMargins | Op::WindowPixelWidth | Op::WindowPixelHeight
        | Op::MakeSparseKeymap | Op::MenuBarMode | Op::ForceModeLineUpdate | Op::TempBuffer => {
            (0, Some(1))
        }
        Op::Eval | Op::Provide | Op::Featurep | Op::OverlaysAt
        | Op::ExpandFileName | Op::RawPropertiesAt | Op::KillNew | Op::CurrentKill | Op::LookingAt | Op::PosixLookingAt
        | Op::MatchString | Op::Macroexpand | Op::Signal => (1, Some(2)),
        Op::Require | Op::SwitchToBuffer | Op::AutoloadDoLoad => (1, Some(3)),
        Op::SplitWindowInternal => (4, Some(5)),
        Op::GetProperty | Op::Defalias | Op::GetCharProperty | Op::SetMarker | Op::DefineError | Op::Gethash
        | Op::ModifySyntaxEntry | Op::SetWindowMargins | Op::SetWindowStart
        | Op::SetWindowNewPixel | Op::LookupKey | Op::ClosureDocument => (2, Some(3)),
        Op::Load => (1, Some(5)),
        Op::YankFinalize => (4, Some(4)),
        Op::MakeOverlay => (2, Some(5)),
        Op::MoveOverlay | Op::DefineKey | Op::MakeObsoleteVariable => (3, Some(4)),
        Op::SetWindowVscroll => (2, Some(4)),
        Op::RemoveOverlays => (0, Some(4)),
        Op::StringMatch | Op::PosixStringMatch => (2, Some(4)),
        Op::MatchData => (0, Some(3)),
        Op::ReSearchForward | Op::ReSearchBackward | Op::PosixSearchForward | Op::PosixSearchBackward | Op::SearchForward | Op::SearchBackward | Op::LocateLibrary => (1, Some(4)),
        Op::WindowVscroll | Op::WindowTotalHeight | Op::WindowResizeApply | Op::WindowTotalWidth => {
            (0, Some(2))
        }
        Op::ClosureMetadata => (6, Some(6)),
        Op::MakeInterpretedClosure => (3, Some(5)),
        Op::EvalToplevel => (3, Some(3)),
    }
}
