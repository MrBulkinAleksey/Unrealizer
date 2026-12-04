#include "UnrealizerKismetPlayer.h"

#include "Algo/BinarySearch.h"
#include "Engine/World.h"
#include "LevelSequenceActor.h"
#include "LevelSequencePlayer.h"
#include "Logging/LogMacros.h"

DEFINE_LOG_CATEGORY_STATIC(LogUnrealizerKismet, Log, All);

static void FinishMatineeEvaluation(ALevelSequenceActor* Sequence)
{
    if (ULevelSequencePlayer* Player = IsValid(Sequence) ? Sequence->GetSequencePlayer() : nullptr)
    {
        // Matinee keeps the last value but stops writing it, allowing another clip to animate the same property.
        Player->SetCompletionModeOverride(EMovieSceneCompletionModeOverride::ForceKeepState);
        Player->StopAtCurrentTime();
    }
}

AUnrealizerKismetPlayer::AUnrealizerKismetPlayer()
{
    PrimaryActorTick.bCanEverTick = true;
    PrimaryActorTick.bStartWithTickEnabled = false;
}

void AUnrealizerKismetPlayer::BeginPlay()
{
    Super::BeginPlay();
    if (GetNetMode() != NM_Standalone || Nodes.IsEmpty())
    {
        return;
    }

    FlareStates.Reserve(Flares.Num());
    for (const FUnrealizerKismetFlare& Flare : Flares)
    {
        const int32 Index = FlareStates.Add({Flare.bInitiallyActive, Flare.bInitiallyHidden});
        UpdateFlare(Index);
    }

    Random.GenerateNewSeed();
    State.SetNum(Nodes.Num());
    for (int32 Index = 0; Index < Nodes.Num(); ++Index)
    {
        const FUnrealizerKismetNode& Node = Nodes[Index];
        State[Index].bOpen = Node.bInitiallyOpen;
        State[Index].SwitchIndices = Node.SwitchIndices;
        if (Node.Kind == EUnrealizerKismetKind::Startup)
        {
            Enqueue({0, Index, TEXT("Out"), ETask::Output});
        }
    }
    SetActorTickEnabled(!Pending.IsEmpty());
}

void AUnrealizerKismetPlayer::Reset()
{
    Super::Reset();
    if (State.IsEmpty() || State.Num() != Nodes.Num()
        || !Nodes.ContainsByPredicate([](const FUnrealizerKismetNode& Node)
        {
            return Node.Kind == EUnrealizerKismetKind::LevelReset;
        }))
    {
        return;
    }

    Pending.Reset();
    Floats.Reset();
    for (int32 Index = 0; Index < Nodes.Num(); ++Index)
    {
        const FUnrealizerKismetNode& Node = Nodes[Index];
        FinishMatineeEvaluation(Node.Sequence);
        State[Index] = FState{};
        State[Index].bOpen = Node.bInitiallyOpen;
        State[Index].SwitchIndices = Node.SwitchIndices;
        if (Node.Kind == EUnrealizerKismetKind::LevelReset)
        {
            Enqueue({Clock, Index, TEXT("Out"), ETask::Output});
        }
    }
    for (int32 Index = 0; Index < Flares.Num(); ++Index)
    {
        FlareStates[Index] = {Flares[Index].bInitiallyActive, Flares[Index].bInitiallyHidden};
        UpdateFlare(Index);
    }
    SetActorTickEnabled(!Pending.IsEmpty());
}

void AUnrealizerKismetPlayer::Enqueue(FTask Task)
{
    const int32 Slot = Algo::UpperBoundBy(Pending, Task.Time, &FTask::Time);
    Pending.Insert(Task, Slot);
}

void AUnrealizerKismetPlayer::Emit(int32 Index, const FUnrealizerKismetOutput& Output, double At)
{
    if (!Output.bEnabled)
    {
        return;
    }
    UE_LOG(LogUnrealizerKismet, Verbose, TEXT("%.3f %d output %s"), At, Nodes[Index].SourceId, *Output.Name.ToString());
    for (const FUnrealizerKismetLink& Link : Output.Links)
    {
        if (Nodes.IsValidIndex(Link.Target) && FMath::IsFinite(Link.Delay) && Link.Delay >= 0)
        {
            Enqueue({At + Link.Delay, Link.Target, Link.Input, ETask::Input});
        }
    }
}

void AUnrealizerKismetPlayer::Emit(int32 Index, FName Pin, double At)
{
    for (const FUnrealizerKismetOutput& Output : Nodes[Index].Outputs)
    {
        if (Output.Name == Pin)
        {
            Emit(Index, Output, At);
        }
    }
}

void AUnrealizerKismetPlayer::Activate(int32 Index, FName Pin, double At)
{
    const FUnrealizerKismetNode& Node = Nodes[Index];
    FState& Runtime = State[Index];
    switch (Node.Kind)
    {
        case EUnrealizerKismetKind::Matinee:
            Transport(Index, Pin, At);
            break;
        case EUnrealizerKismetKind::Delay:
            if (Pin == TEXT("Start") && (!Runtime.bWaiting || Node.bRestartDelay))
            {
                const float Duration = Node.bHasFloatInput ? ReadFloat(Node.FloatInput) : Node.Duration;
                if (FMath::IsFinite(Duration) && Duration >= 0)
                {
                    Runtime.bWaiting = true;
                    Enqueue({At + Duration, Index, TEXT("Finished"), ETask::Output, ++Runtime.Revision});
                }
            }
            break;
        case EUnrealizerKismetKind::SetFloat:
            if (Pin == TEXT("In") && Node.bHasFloatInput)
            {
                const float Value = ReadFloat(Node.FloatInput);
                for (int32 Target : Node.FloatTargets)
                {
                    Floats.Add(Target, Value);
                }
                Emit(Index, TEXT("Out"), At);
            }
            break;
        case EUnrealizerKismetKind::Switch:
            if (Pin == TEXT("In"))
            {
                ActivateSwitch(Index, At);
            }
            break;
        case EUnrealizerKismetKind::Gate:
            if (Pin == TEXT("In") && Runtime.bOpen)
            {
                Emit(Index, TEXT("Out"), At);
                if (Node.AutoCloseCount > 0 && ++Runtime.Passes >= Node.AutoCloseCount)
                {
                    Runtime.bOpen = false;
                    Runtime.Passes = 0;
                }
            }
            else if (Pin == TEXT("Open") || Pin == TEXT("Close") || Pin == TEXT("Toggle"))
            {
                Runtime.bOpen = Pin == TEXT("Open") || (Pin == TEXT("Toggle") && !Runtime.bOpen);
            }
            break;
        case EUnrealizerKismetKind::RandomSwitch:
            if (Pin == TEXT("In"))
            {
                TArray<int32, TInlineAllocator<8>> Choices;
                for (int32 Slot = 0; Slot < Node.Outputs.Num(); ++Slot)
                {
                    if (Node.Outputs[Slot].bEnabled)
                    {
                        Choices.Add(Slot);
                    }
                }
                if (!Choices.IsEmpty())
                {
                    Emit(Index, Node.Outputs[Choices[Random.RandRange(0, Choices.Num() - 1)]], At);
                }
            }
            break;
        case EUnrealizerKismetKind::ToggleFlare:
        case EUnrealizerKismetKind::HideFlare:
            SetFlareState(Index, Pin, At);
            break;
        case EUnrealizerKismetKind::Startup:
        case EUnrealizerKismetKind::LevelReset:
            break;
    }
}

float AUnrealizerKismetPlayer::ReadFloat(const FUnrealizerKismetFloatInput& Input)
{
    if (Input.Variable > 0)
    {
        const float* Value = Floats.Find(Input.Variable);
        return Value ? *Value : Input.Min;
    }
    return Input.Min == Input.Max ? Input.Min : Random.FRandRange(Input.Min, Input.Max);
}

void AUnrealizerKismetPlayer::ActivateSwitch(int32 Index, double At)
{
    const FUnrealizerKismetNode& Node = Nodes[Index];
    FState& Runtime = State[Index];
    const int32 Count = Node.Outputs.Num();
    if (Count == 0)
    {
        return;
    }
    TSet<int32> Selected;
    for (int32& Entry : Runtime.SwitchIndices)
    {
        if (Entry > 0 && Entry <= Count && Node.Outputs[Entry - 1].bEnabled
            && !Runtime.DisabledOutputs.Contains(Entry - 1))
        {
            Selected.Add(Entry - 1);
        }
        if (Node.SwitchIncrement != 0)
        {
            const int64 Next = static_cast<int64>(Entry) + Node.SwitchIncrement;
            Entry = Node.bSwitchLooping
                ? static_cast<int32>(1 + (Next - 1) % Count)
                : static_cast<int32>(FMath::Clamp<int64>(Next, MIN_int32, MAX_int32));
        }
    }
    for (int32 Slot = 0; Slot < Count; ++Slot)
    {
        if (Selected.Contains(Slot))
        {
            Emit(Index, Node.Outputs[Slot], At);
            if (Node.bSwitchDisableAfterUse)
            {
                Runtime.DisabledOutputs.Add(Slot);
            }
        }
    }
}

void AUnrealizerKismetPlayer::UpdateFlare(int32 Index)
{
    const FFlareState& StateForFlare = FlareStates[Index];
    const bool bHidden = StateForFlare.bHidden || !StateForFlare.bActive;
    for (AActor* Element : Flares[Index].Actors)
    {
        if (IsValid(Element))
        {
            Element->SetActorHiddenInGame(bHidden);
        }
    }
}

void AUnrealizerKismetPlayer::SetFlareState(int32 NodeIndex, FName Pin, double At)
{
    const FUnrealizerKismetNode& Node = Nodes[NodeIndex];
    const bool bChangeHidden = Node.Kind == EUnrealizerKismetKind::HideFlare;
    const bool bToggle = Pin == TEXT("Toggle");
    const bool bSet = Pin == (bChangeHidden ? TEXT("Hide") : TEXT("Turn On"));
    const bool bReset = Pin == (bChangeHidden ? TEXT("UnHide") : TEXT("Turn Off"));
    if (!bToggle && !bSet && !bReset)
    {
        return;
    }
    for (const int32 Index : Node.FlareTargets)
    {
        if (FlareStates.IsValidIndex(Index))
        {
            FFlareState& Flare = FlareStates[Index];
            bool& Flag = bChangeHidden ? Flare.bHidden : Flare.bActive;
            Flag = bToggle ? !Flag : bSet;
            UpdateFlare(Index);
        }
    }
    Emit(NodeIndex, TEXT("Out"), At);
}

void AUnrealizerKismetPlayer::Evaluate(int32 Index, double At)
{
    FState& Runtime = State[Index];
    const FUnrealizerKismetNode& Node = Nodes[Index];
    Runtime.Position = FMath::Clamp(Runtime.Position + (At - Runtime.LastUpdate) * Runtime.Direction * Node.Rate,
        0.0, static_cast<double>(Node.Duration));
    Runtime.LastUpdate = At;
    if (ULevelSequencePlayer* Player = IsValid(Node.Sequence) ? Node.Sequence->GetSequencePlayer() : nullptr)
    {
        // A Sequencer section excludes its upper bound. Sample inside the final tick.
        const float Position = static_cast<float>(FMath::Min(Runtime.Position, FMath::Max(0.0, Node.Duration - 1.0 / 24000.0)));
        Player->SetPlaybackPosition(FMovieSceneSequencePlaybackParams(Position, EUpdatePositionMethod::Jump));
    }
}

void AUnrealizerKismetPlayer::Transport(int32 Index, FName Pin, double At)
{
    const FUnrealizerKismetNode& Node = Nodes[Index];
    FState& Runtime = State[Index];
    if (!FMath::IsFinite(Node.Rate) || Node.Rate <= 0 || !FMath::IsFinite(Node.Duration) || Node.Duration <= 0)
    {
        return;
    }
    if (Runtime.Direction)
    {
        Evaluate(Index, At);
    }

    if (Pin == TEXT("Play"))
    {
        if (Node.bRewindOnPlay || (Node.bRewindWhilePlaying && Runtime.Direction != 0) || Runtime.Position >= Node.Duration)
        {
            Runtime.Position = 0;
        }
        Runtime.Direction = 1;
    }
    else if (Pin == TEXT("Reverse"))
    {
        if (Runtime.Position <= 0)
        {
            Runtime.Position = Node.Duration;
        }
        Runtime.Direction = -1;
    }
    else if (Pin == TEXT("Pause"))
    {
        Swap(Runtime.PausedDirection, Runtime.Direction);
    }
    else if (Pin == TEXT("Stop"))
    {
        Runtime.Direction = 0;
    }
    else if (Pin == TEXT("Change Dir") && Runtime.Direction != 0)
    {
        Runtime.Direction = -Runtime.Direction;
    }
    else
    {
        return;
    }
    UE_LOG(LogUnrealizerKismet, Verbose, TEXT("%.3f %d input %s at %.3f"), At, Node.SourceId, *Pin.ToString(), Runtime.Position);
    if (Pin != TEXT("Pause"))
    {
        Runtime.PausedDirection = 0;
    }
    Runtime.LastUpdate = At;
    ++Runtime.Revision;
    if (Runtime.Direction)
    {
        Evaluate(Index, At);
        SchedulePlayback(Index, At, Pin == TEXT("Play") && Runtime.Position == 0);
    }
    else
    {
        FinishMatineeEvaluation(Node.Sequence);
    }
}

void AUnrealizerKismetPlayer::SchedulePlayback(int32 Index, double At, bool bIncludeCurrent)
{
    const FUnrealizerKismetNode& Node = Nodes[Index];
    const FState& Runtime = State[Index];
    const bool bForward = Runtime.Direction > 0;
    for (const FUnrealizerKismetMarker& Marker : Node.Markers)
    {
        const double Distance = (Marker.Seconds - Runtime.Position) * Runtime.Direction;
        if ((bForward ? Marker.bForwards : Marker.bBackwards) && (Distance > 1e-6 || (bIncludeCurrent && Distance == 0))
            && Marker.Seconds >= 0 && Marker.Seconds <= Node.Duration)
        {
            Enqueue({At + Distance / Node.Rate, Index, Marker.Name, ETask::Output, Runtime.Revision});
        }
    }
    const double Remaining = bForward ? Node.Duration - Runtime.Position : Runtime.Position;
    Enqueue({At + Remaining / Node.Rate, Index, NAME_None, ETask::Boundary, Runtime.Revision});
}

void AUnrealizerKismetPlayer::Tick(float DeltaSeconds)
{
    Super::Tick(DeltaSeconds);
    Clock += DeltaSeconds;
    // A malformed zero-delay cycle must never monopolize the game thread.
    int32 Budget = 1024;
    while (!Pending.IsEmpty() && Pending[0].Time <= Clock && Budget-- > 0)
    {
        const FTask Task = Pending[0];
        Pending.RemoveAt(0, EAllowShrinking::No);
        FState& Runtime = State[Task.Node];
        if (Task.Kind == ETask::Input)
        {
            Activate(Task.Node, Task.Pin, Task.Time);
        }
        else if (Task.Revision == Runtime.Revision)
        {
            if (Task.Kind == ETask::Output)
            {
                Runtime.bWaiting = false;
                Emit(Task.Node, Task.Pin, Task.Time);
            }
            else
            {
                Evaluate(Task.Node, Task.Time);
                const FName Boundary = Runtime.Direction > 0 ? TEXT("Completed") : TEXT("Aborted");
                Emit(Task.Node, Boundary, Task.Time);
                if (Nodes[Task.Node].bLoop)
                {
                    Runtime.Position = Runtime.Direction > 0 ? 0 : Nodes[Task.Node].Duration;
                    SchedulePlayback(Task.Node, Task.Time, true);
                }
                else
                {
                    Runtime.Direction = 0;
                    FinishMatineeEvaluation(Nodes[Task.Node].Sequence);
                }
            }
        }
    }

    if (Budget < 0)
    {
        UE_LOG(LogUnrealizerKismet, Warning, TEXT("Stopped %s after too many simultaneous flow operations"), *GetName());
        SetActorTickEnabled(false);
        return;
    }
    for (int32 Index = 0; Index < State.Num(); ++Index)
    {
        if (State[Index].Direction)
        {
            Evaluate(Index, Clock);
        }
    }
    if (Pending.IsEmpty())
    {
        SetActorTickEnabled(false);
    }
}
