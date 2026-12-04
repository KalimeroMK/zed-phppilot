<?php

declare(strict_types=1);

use App\Controller\BlogController;
use App\Controller\SiteController;
use Yiisoft\Router\Group;
use Yiisoft\Router\Route;

return [
    Route::get('/')
        ->action([SiteController::class, 'index'])
        ->name('site/index'),

    Group::create('/blog')
        ->routes(
            Route::get('')
                ->action([BlogController::class, 'index'])
                ->name('blog/index'),
            Route::get('/{slug}')
                ->action([BlogController::class, 'view'])
                ->name('blog/view'),
        ),
];
