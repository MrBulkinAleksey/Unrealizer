#pragma once

#include "CoreMinimal.h"
#include "GameFramework/Actor.h"
#include "UnrealizerKismetPlayer.generated.h"

class ALevelSequenceActor;

UENUM(BlueprintType)
enum class EUnrealizerKismetKind : uint8
{
    Startup,
    Matinee,
    Delay,
    Gate,
    RandomSwitch
};

USTRUCT(BlueprintType)
struct FUnrealizerKismetLink
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Kismet")
    int32 Target = INDEX_NONE;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    FName Input;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    float Delay = 0;
};

USTRUCT(BlueprintType)
struct FUnrealizerKismetOutput
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Kismet")
    FName Name;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    bool bEnabled = true;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    TArray<FUnrealizerKismetLink> Links;
};

USTRUCT(BlueprintType)
struct FUnrealizerKismetMarker
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Matinee")
    FName Name;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    float Seconds = 0;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    bool bForwards = true;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    bool bBackwards = true;
};

USTRUCT(BlueprintType)
struct FUnrealizerKismetNode
{
    GENERATED_BODY()

    UPROPERTY(EditAnywhere, Category = "Kismet")
    int32 SourceId = 0;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    EUnrealizerKismetKind Kind = EUnrealizerKismetKind::Startup;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    TArray<FUnrealizerKismetOutput> Outputs;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    TObjectPtr<ALevelSequenceActor> Sequence = nullptr;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    TArray<FUnrealizerKismetMarker> Markers;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    float Duration = 0;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    float Rate = 1;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    bool bLoop = false;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    bool bRewindOnPlay = false;

    UPROPERTY(EditAnywhere, Category = "Matinee")
    bool bRewindWhilePlaying = false;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    bool bInitiallyOpen = true;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    int32 AutoCloseCount = 0;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    bool bRestartDelay = false;
};

/** Executes the imported, level-startup subset of Kismet in standalone games. */
UCLASS(BlueprintType)
class UNREALIZERKISMET_API AUnrealizerKismetPlayer : public AActor
{
    GENERATED_BODY()

public:
    AUnrealizerKismetPlayer();
    void Tick(float DeltaSeconds) override;

    UPROPERTY(EditAnywhere, Category = "Kismet")
    TArray<FUnrealizerKismetNode> Nodes;

protected:
    void BeginPlay() override;

private:
    struct FState
    {
        double Position = 0;
        double LastUpdate = 0;
        int32 Direction = 0;
        int32 PausedDirection = 0;
        int32 Revision = 0;
        int32 Passes = 0;
        bool bOpen = true;
        bool bWaiting = false;
    };

    enum class ETask : uint8 { Input, Output, Boundary };

    struct FTask
    {
        double Time;
        int32 Node;
        FName Pin;
        ETask Kind;
        int32 Revision = 0;
    };

    void Enqueue(FTask Task);
    void Activate(int32 Index, FName Pin, double At);
    void Emit(int32 Index, const FUnrealizerKismetOutput& Output, double At);
    void Emit(int32 Index, FName Pin, double At);
    void Transport(int32 Index, FName Pin, double At);
    void SchedulePlayback(int32 Index, double At, bool bIncludeCurrent = false);
    void Evaluate(int32 Index, double At);

    TArray<FState> State;
    TArray<FTask> Pending;
    FRandomStream Random;
    double Clock = 0;
};
